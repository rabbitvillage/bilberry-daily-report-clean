//! Public account reporting only. This crate has no exchange trading client.
pub mod net;
pub mod runner;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Days, FixedOffset, NaiveDate, TimeZone, Timelike, Utc};
use rust_decimal::Decimal as D;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Window {
    pub date: String,
    pub start: i64,
    pub end_exclusive: i64,
}
pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).unwrap()
}
pub fn window(date: &str) -> Result<Window> {
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").context("invalid report date")?;
    let start = jst()
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .single()
        .context("invalid day boundary")?
        .timestamp();
    Ok(Window {
        date: date.to_string(),
        start,
        end_exclusive: start + 86400,
    })
}
/// Before today's 09:00, the latest due report is for the day before yesterday.
pub fn latest_due(now: DateTime<Utc>) -> Result<Window> {
    let local = now.with_timezone(&jst());
    let days = if local.hour() >= 9 { 1 } else { 2 };
    window(
        &local
            .date_naive()
            .checked_sub_days(Days::new(days))
            .context("date underflow")?
            .to_string(),
    )
}
pub fn number(v: &Value) -> Result<D> {
    let s = match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => anyhow::bail!("missing or invalid monetary value"),
    };
    D::from_str(&s)
        .or_else(|_| D::from_scientific(&s))
        .context("invalid decimal")
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .context("missing activity text field")
}
fn operation(kind: &str) -> bool {
    matches!(
        kind,
        "TRADE"
            | "MERGE"
            | "SPLIT"
            | "REDEEM"
            | "CONVERSION"
            | "CONVERT"
            | "COMPRESS"
            | "WRAP"
            | "UNWRAP"
    )
}
fn income(kind: &str) -> bool {
    matches!(
        kind,
        "REWARD"
            | "REBATE"
            | "MAKER_REBATE"
            | "TAKER_REBATE"
            | "YIELD"
            | "YIELD_INCOME"
            | "REFERRAL"
            | "REFERRAL_REWARD"
            | "DEPOSIT"
            | "WITHDRAWAL"
            | "TIP"
    )
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityStats {
    pub buy_cash: D,
    pub sell_cash: D,
    pub credited_income_cash: D,
    pub operations: usize,
    pub counts: BTreeMap<String, usize>,
    pub raw_rows: usize,
    pub unique_events: usize,
    pub unique_conditions: usize,
    pub operations_without_event_label: usize,
    pub excluded_account_rows: usize,
    pub economics_sha256: String,
}
pub fn activities(rows: &[Value], wallet: &str, w: &Window) -> Result<ActivityStats> {
    let mut result = ActivityStats {
        buy_cash: D::ZERO,
        sell_cash: D::ZERO,
        credited_income_cash: D::ZERO,
        operations: 0,
        counts: BTreeMap::new(),
        raw_rows: rows.len(),
        unique_events: 0,
        unique_conditions: 0,
        operations_without_event_label: 0,
        excluded_account_rows: 0,
        economics_sha256: String::new(),
    };
    let mut events = BTreeSet::new();
    let mut conditions = BTreeSet::new();
    let mut economics = Vec::new();
    let mut previous = None;
    for row in rows {
        ensure!(
            text(row, "proxy_wallet")?.eq_ignore_ascii_case(wallet),
            "activity wallet mismatch"
        );
        let t = row["timestamp"]
            .as_i64()
            .context("invalid activity timestamp")?;
        ensure!(
            t >= w.start && t < w.end_exclusive,
            "activity outside requested day"
        );
        ensure!(previous.is_none_or(|p| t >= p), "activity order changed");
        previous = Some(t);
        let kind = text(row, "type")?;
        let side = text(row, "side")?;
        let cash = number(&row["usdc_size"])?;
        let qty = number(&row["size"])?;
        let price = number(&row["price"])?;
        ensure!(
            cash >= D::ZERO && qty >= D::ZERO && price >= D::ZERO,
            "negative activity amount"
        );
        let tx = text(row, "transaction_hash")?;
        ensure!(
            tx.starts_with("0x")
                && tx.len() == 66
                && tx[2..].bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid activity transaction identity"
        );
        let condition = text(row, "condition_id")?;
        let token = text(row, "token_id")?;
        let outcome = row["outcome_index"]
            .as_i64()
            .context("invalid outcome index")?;
        if operation(kind) {
            result.operations += 1;
            let label = if kind == "TRADE" {
                ensure!(
                    matches!(side, "BUY" | "SELL") && qty > D::ZERO && price <= D::ONE,
                    "invalid trade economics"
                );
                if side == "BUY" {
                    result.buy_cash += cash;
                } else {
                    result.sell_cash += cash;
                }
                side
            } else {
                kind
            };
            *result.counts.entry(label.into()).or_default() += 1;
            if !condition.is_empty() {
                conditions.insert(condition);
            }
            if let Some(event) = row["event_slug"].as_str().filter(|s| !s.is_empty()) {
                events.insert(event);
            } else {
                result.operations_without_event_label += 1;
            }
        } else {
            ensure!(
                income(kind),
                "unrecognized activity type; report needs review"
            );
            result.excluded_account_rows += 1;
            if !matches!(kind, "DEPOSIT" | "WITHDRAWAL" | "TIP") {
                result.credited_income_cash += cash;
            }
        }
        // Retain multiplicity: identical fills in one settlement transaction can be legitimate.
        // Display enrichment is deliberately excluded from the two-pass economics comparison.
        economics.push(serde_json::to_string(&(
            t,
            kind,
            side,
            tx,
            condition,
            token,
            outcome,
            qty.normalize().to_string(),
            cash.normalize().to_string(),
            price.normalize().to_string(),
        ))?);
    }
    economics.sort();
    result.economics_sha256 = format!("{:x}", Sha256::digest(serde_json::to_vec(&economics)?));
    result.unique_events = events.len();
    result.unique_conditions = conditions.len();
    Ok(result)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PnlStats {
    pub realized_delta: D,
    pub wallet_income_delta: Option<D>,
    pub start_realized: D,
    pub end_realized: D,
    pub start_source_block: u64,
    pub end_source_block: u64,
    pub source_fidelity: String,
    pub output_fidelity: String,
    pub interpretation: String,
}
pub fn pnl(value: &Value, wallet: &str, w: &Window) -> Result<PnlStats> {
    let data = &value["data"];
    ensure!(
        text(data, "proxy_wallet")?.eq_ignore_ascii_case(wallet),
        "PnL wallet mismatch"
    );
    ensure!(
        text(data, "fidelity")? == "1h",
        "unexpected PnL output grid"
    );
    let source = text(data, "source_fidelity")?;
    ensure!(!source.is_empty(), "PnL source precision missing");
    let points = data["points"].as_array().context("missing PnL points")?;
    let mut times = BTreeSet::new();
    let mut previous = None;
    for p in points {
        let t = p["timestamp"].as_i64().context("missing PnL timestamp")?;
        ensure!(
            times.insert(t) && previous.is_none_or(|x| t > x),
            "duplicate or unordered PnL points"
        );
        previous = Some(t);
    }
    let find = |time| {
        points
            .iter()
            .find(|p| p["timestamp"].as_i64() == Some(time))
            .context("exact report boundary absent from PnL series")
    };
    let start = find(w.start)?;
    let end = find(w.end_exclusive)?;
    let realized = |p: &Value| -> Result<D> {
        let total = number(&p["realized_pnl"])?;
        let sum = number(&p["realized_market_pnl"])?
            + number(&p["realized_lp_pnl"])?
            + number(&p["realized_combo_pnl"])?;
        ensure!(
            (sum - total).abs() <= D::new(3, 6),
            "inconsistent realized PnL components"
        );
        Ok(total)
    };
    let a = realized(start)?;
    let b = realized(end)?;
    let start_block = start["source_block"]
        .as_u64()
        .context("missing start source block")?;
    let end_block = end["source_block"]
        .as_u64()
        .context("missing end source block")?;
    ensure!(
        start_block > 0 && end_block >= start_block,
        "invalid PnL source block order"
    );
    let wallet_income_delta = if start["wallet_income"].is_null() || end["wallet_income"].is_null()
    {
        None
    } else {
        Some(number(&end["wallet_income"])? - number(&start["wallet_income"])?)
    };
    Ok(PnlStats { realized_delta:b-a, wallet_income_delta, start_realized:a, end_realized:b,
        start_source_block:start_block, end_source_block:end_block, source_fidelity:source.into(),
        output_fidelity:"1h".into(),
        interpretation:"official cumulative snapshot difference; carried historical points are not exact intraday accounting".into() })
}

/// Validate using response-receipt time. Custody statistics do not gate a public activity report.
pub fn freshness(value: &Value, received_at: i64, end: i64) -> Result<()> {
    let d = &value["data"];
    let as_of = DateTime::parse_from_rfc3339(
        d["computed_at"]
            .as_str()
            .context("missing freshness timestamp")?,
    )
    .context("invalid freshness timestamp")?
    .timestamp();
    let age = d["age_seconds"].as_i64().context("missing freshness age")?;
    ensure!(
        as_of <= received_at + 5
            && as_of >= end
            && (0..=300).contains(&age)
            && received_at.saturating_sub(as_of) <= 300,
        "public data freshness insufficient"
    );
    let mechanisms = d["serving"]["mechanisms"]
        .as_array()
        .context("missing serving mechanisms")?;
    for name in ["activity_feed", "pnl"] {
        let matching: Vec<_> = mechanisms.iter().filter(|m| m["name"] == name).collect();
        ensure!(matching.len() == 1, "missing or duplicate report mechanism");
        let m = matching[0];
        let age = m["age_seconds"]
            .as_i64()
            .context("mechanism age unavailable")?;
        ensure!(
            (0..=300).contains(&age) && received_at - age >= end,
            "report projection has not caught up"
        );
    }
    let ingestion = &d["ingestion"];
    ensure!(
        ingestion["chain_id"] == 137 && ingestion["cursors"].as_u64().is_some_and(|n| n > 0),
        "wrong chain or no ingestion cursors"
    );
    let lo = ingestion["min_synced_block"]
        .as_u64()
        .context("ingestion floor unknown")?;
    let hi = ingestion["max_synced_block"]
        .as_u64()
        .context("ingestion head unknown")?;
    ensure!(lo > 0 && hi >= lo, "inconsistent ingestion range");
    let lagging = ingestion["lagging"]
        .as_array()
        .context("ingestion lag unknown")?;
    ensure!(!lagging.is_empty(), "missing live ingestion cursor details");
    for cursor in lagging
        .iter()
        .chain(std::iter::once(&ingestion["most_lagged"]))
    {
        let block = cursor["block"].as_u64().context("missing cursor block")?;
        let behind = cursor["behind_max"]
            .as_u64()
            .context("missing cursor lag")?;
        ensure!(
            block >= lo && block <= hi && behind == hi - block,
            "inconsistent ingestion cursor"
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub account: String,
    pub window: Window,
    pub generated_at: i64,
    pub activity: ActivityStats,
    pub pnl: PnlStats,
    pub activity_pages: usize,
    pub two_pass_verified: bool,
}
fn money(v: D) -> String {
    format!("{:.2}", v.round_dp(2))
}
impl Report {
    pub fn message(&self) -> String {
        let a = &self.activity;
        let n = |k| a.counts.get(k).copied().unwrap_or(0);
        let mut s = format!(
            "📊 bilberry『跟單目標』日報\n{}｜日本時間 00:00～24:00\n\n買入總金額：${}\n操作次數：{} 次\n買入 {}／賣出 {}／合併 {}／拆分 {}／贖回 {}／轉換 {}\n涉及事件：{} 個；子市場：{} 個\n\n已實現損益：${}（官方快照差額）\n",
            self.window.date,
            money(a.buy_cash),
            a.operations,
            n("BUY"),
            n("SELL"),
            n("MERGE"),
            n("SPLIT"),
            n("REDEEM"),
            n("CONVERSION") + n("CONVERT"),
            a.unique_events,
            a.unique_conditions,
            money(self.pnl.realized_delta)
        );
        s.push_str(&format!(
            "另列回饋等入帳：${}（依活動紀錄，未合算總收益）\n",
            money(a.credited_income_cash)
        ));
        if self.pnl.wallet_income_delta != Some(a.credited_income_cash) {
            s.push_str("回饋活動與損益曲線尚未對齊，兩者分開保留。\n");
        }
        if n("COMPRESS") + n("WRAP") + n("UNWRAP") > 0 {
            s.push_str(&format!(
                "其他部位操作：{} 次\n",
                n("COMPRESS") + n("WRAP") + n("UNWRAP")
            ));
        }
        if a.operations_without_event_label > 0 {
            s.push_str(&format!(
                "其中 {} 次操作尚缺事件名稱，事件數可能低估。\n",
                a.operations_without_event_label
            ));
        }
        s.push_str("\n範圍：目標帳號全部操作，不套用 $200 跟單門檻；非我方模擬帳冊。\n操作按活動紀錄逐筆計數，同一事件可有多次操作。\n損益已扣成本，不重扣手續費；不含未平倉浮動盈虧。\n");
        if self.pnl.source_fidelity == "1d" {
            s.push_str("損益原始精度為日級，以兩個日界線曲線點相減，非午夜逐秒精算。\n");
        } else {
            s.push_str("損益按官方日界線快照相減，非逐筆重建成本帳。\n");
        }
        s.push_str("資料來源：官方活動紀錄與已實現損益曲線；完整分頁已重讀核對。");
        s
    }
}
