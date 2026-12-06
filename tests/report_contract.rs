use bilberry_daily_report::*;
use chrono::{TimeZone, Utc};
use rust_decimal::Decimal as D;
use serde_json::{Value, json};
fn row(kind: &str, side: &str, cash: &str, time: i64) -> Value {
    json!({"proxy_wallet":"synthetic-account","timestamp":time,"type":kind,"side":side,"usdc_size":cash,
        "size":"10","price":"0.2","transaction_hash":format!("0x{}","a".repeat(64)),
        "condition_id":"synthetic-condition","token_id":"synthetic-token","outcome_index":0,"event_slug":"synthetic-event"})
}
fn curve(w: &Window) -> Value {
    json!({"data":{"proxy_wallet":"synthetic-account","fidelity":"1h","source_fidelity":"1d","points":[
        {"timestamp":w.start,"source_block":100,"realized_pnl":"25","realized_market_pnl":"25", "realized_lp_pnl":"0","realized_combo_pnl":"0","wallet_income":"1","unrealized_pnl":"1000","fees_paid":"-12"},
        {"timestamp":w.end_exclusive,"source_block":200,"realized_pnl":"19.125","realized_market_pnl":"19.125", "realized_lp_pnl":"0","realized_combo_pnl":"0","wallet_income":"1.5","unrealized_pnl":"-7000","fees_paid":"-20"}
    ]}})
}
#[test]
fn jst_calendar_and_due_time_are_exact() {
    let w = window("2026-09-20").unwrap();
    assert_eq!(w.start, 1789830000);
    assert_eq!(w.end_exclusive, 1789916400);
    assert_eq!(
        latest_due(Utc.with_ymd_and_hms(2026, 9, 21, 0, 0, 0).unwrap()).unwrap(),
        w
    );
    assert_eq!(
        latest_due(Utc.with_ymd_and_hms(2026, 9, 20, 23, 59, 59).unwrap())
            .unwrap()
            .date,
        "2026-09-19"
    );
    assert_eq!(
        window("2024-02-29").unwrap().end_exclusive,
        window("2024-03-01").unwrap().start
    );
}

#[test]
fn scientific_notation_remains_exact_and_missing_values_are_rejected() {
    assert_eq!(number(&json!("1.23e-7")).unwrap(), D::new(123, 9));
    assert_eq!(
        number(&serde_json::from_str::<Value>("1.23e-7").unwrap()).unwrap(),
        D::new(123, 9)
    );
    assert!(number(&Value::Null).is_err());
}
#[test]
fn buy_cash_uses_cash_field_and_all_sizes_including_below_threshold() {
    let w = window("2026-09-20").unwrap();
    let rows = vec![
        row("TRADE", "BUY", "1.125", w.start),
        row("TRADE", "BUY", "283.2762", w.start),
        row("TRADE", "SELL", "500", w.start + 1),
        row("MERGE", "", "10", w.start + 2),
        row("REDEEM", "", "10", w.start + 3),
    ];
    let s = activities(&rows, "synthetic-account", &w).unwrap();
    assert_eq!(s.buy_cash, D::new(2844012, 4));
    assert_eq!(s.sell_cash, D::from(500));
    assert_eq!(s.operations, 5);
    assert_eq!(s.unique_events, 1);
    assert_eq!(s.unique_conditions, 1);
}
#[test]
fn account_cashflows_do_not_become_operations_or_buy_volume() {
    let w = window("2026-09-20").unwrap();
    let rows = vec![
        row("DEPOSIT", "", "900", w.start),
        row("REWARD", "", "50", w.start),
    ];
    let s = activities(&rows, "synthetic-account", &w).unwrap();
    assert_eq!(s.buy_cash, D::ZERO);
    assert_eq!(s.operations, 0);
    assert_eq!(s.excluded_account_rows, 2);
    assert_eq!(s.credited_income_cash, D::from(50));
}
#[test]
fn identical_fills_in_same_transaction_keep_multiplicity() {
    let w = window("2026-09-20").unwrap();
    let r = row("TRADE", "BUY", "1", w.start);
    let a = activities(&[r.clone(), r.clone()], "synthetic-account", &w).unwrap();
    let b = activities(&[r], "synthetic-account", &w).unwrap();
    assert_eq!(a.operations, 2);
    assert_eq!(a.buy_cash, D::from(2));
    assert_ne!(a.economics_sha256, b.economics_sha256);
}
#[test]
fn descriptions_can_change_without_changing_economic_digest() {
    let w = window("2026-09-20").unwrap();
    let r = row("REDEEM", "", "1", w.start);
    let mut changed = r.clone();
    changed["outcome"] = json!("enriched later");
    changed["event_slug"] = json!("");
    assert_eq!(
        activities(&[r], "synthetic-account", &w)
            .unwrap()
            .economics_sha256,
        activities(&[changed], "synthetic-account", &w)
            .unwrap()
            .economics_sha256
    );
}
#[test]
fn boundaries_and_invalid_financial_rows_fail_closed() {
    let w = window("2026-09-20").unwrap();
    for r in [
        row("TRADE", "BUY", "1", w.start - 1),
        row("TRADE", "BUY", "1", w.end_exclusive),
        row("TRADE", "BUY", "-1", w.start),
        row("TRADE", "", "1", w.start),
        row("NEW_UNKNOWN_TYPE", "", "1", w.start),
    ] {
        assert!(activities(&[r], "synthetic-account", &w).is_err());
    }
    assert!(activities(&[row("TRADE", "BUY", "1", w.start)], "wrong-account", &w).is_err());
    let mut missing = row("TRADE", "BUY", "1", w.start);
    missing["usdc_size"] = Value::Null;
    assert!(activities(&[missing], "synthetic-account", &w).is_err());
}
#[test]
fn realized_profit_is_signed_snapshot_delta_without_fee_double_count_or_marks() {
    let w = window("2026-09-20").unwrap();
    let p = pnl(&curve(&w), "synthetic-account", &w).unwrap();
    assert_eq!(p.realized_delta, D::new(-5875, 3));
    assert_eq!(p.wallet_income_delta, Some(D::new(5, 1)));
    assert_eq!(p.source_fidelity, "1d");
}
#[test]
fn missing_pnl_boundaries_nulls_and_bad_compositions_never_turn_into_zero() {
    let w = window("2026-09-20").unwrap();
    for mode in 0..4 {
        let mut v = curve(&w);
        match mode {
            0 => v["data"]["points"][1]["timestamp"] = json!(w.end_exclusive - 3600),
            1 => v["data"]["points"][1]["realized_pnl"] = Value::Null,
            2 => v["data"]["points"][1]["realized_market_pnl"] = json!("500"),
            _ => v["data"]["points"][1]["source_block"] = json!(99),
        }
        assert!(pnl(&v, "synthetic-account", &w).is_err());
    }
    let mut v = curve(&w);
    v["data"]["points"][0]["wallet_income"] = Value::Null;
    assert_eq!(
        pnl(&v, "synthetic-account", &w)
            .unwrap()
            .wallet_income_delta,
        None
    );
}
fn status(now: i64) -> Value {
    json!({"data":{"computed_at":chrono::DateTime::from_timestamp(now,0).unwrap().to_rfc3339(),"age_seconds":1,
        "serving":{"mechanisms":[{"name":"activity_feed","age_seconds":2},{"name":"pnl","age_seconds":4},
            {"name":"custody_balances","age_seconds":null}]},
        "ingestion":{"chain_id":137,"cursors":4,"min_synced_block":100,"max_synced_block":101,
            "lagging":[{"block":100,"behind_max":1}],"most_lagged":{"block":100,"behind_max":1}}}})
}
#[test]
fn report_freshness_uses_received_time_and_ignores_unrelated_custody_stats() {
    let now = 1789970000;
    assert!(freshness(&status(now - 10), now, now - 86400).is_ok());
    assert!(freshness(&status(now - 400), now, now - 86400).is_err());
    let mut v = status(now);
    v["data"]["serving"]["mechanisms"][1]["age_seconds"] = json!(301);
    assert!(freshness(&v, now, now - 86400).is_err());
}
#[test]
fn message_explains_precision_and_never_exposes_account_wallet() {
    let w = window("2026-09-20").unwrap();
    let r = Report {
        schema_version: 1,
        account: "bilberry".into(),
        activity: activities(&[], "synthetic-account", &w).unwrap(),
        pnl: pnl(&curve(&w), "synthetic-account", &w).unwrap(),
        window: w,
        generated_at: 1,
        activity_pages: 1,
        two_pass_verified: true,
    };
    let text = r.message();
    assert!(text.contains("$-5.88"));
    assert!(text.contains("原始精度為日級"));
    assert!(text.contains("買入總金額：$0.00"));
    assert!(!text.contains("synthetic-account"));
    assert!(text.chars().count() < 4096);
}
