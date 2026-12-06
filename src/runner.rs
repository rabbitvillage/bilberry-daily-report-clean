use crate::{
    Report, Window, activities, freshness, latest_due,
    net::{self, Api, Telegram},
    pnl, window,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

#[derive(Deserialize)]
pub struct Config {
    pub account: String,
    pub source_wallet: String,
    pub first_report_date: String,
}
pub struct Options {
    pub config: PathBuf,
    pub state: PathBuf,
    pub telegram: Option<PathBuf>,
    pub date: Option<String>,
    pub send: bool,
}
fn gather(
    api: &mut Api,
    config: &Config,
    w: &Window,
    state: &Path,
) -> Result<(Report, Value, Value, Value)> {
    let status = api.get("/v2/status", &[], state)?;
    freshness(&status, Utc::now().timestamp(), w.end_exclusive)?;
    let (rows, pages) = api.activity(&config.source_wallet, w, state)?;
    let a = activities(&rows, &config.source_wallet, w)?;
    thread::sleep(Duration::from_millis(300));
    let (again, _) = api.activity(&config.source_wallet, w, state)?;
    let b = activities(&again, &config.source_wallet, w)?;
    ensure!(
        a.economics_sha256 == b.economics_sha256,
        "activity history changed between complete reads"
    );
    let interval = if Utc::now().timestamp() - w.start < 25 * 86400 {
        "1m"
    } else {
        "all"
    };
    let query = [
        ("user", config.source_wallet.clone()),
        ("interval", interval.into()),
        ("fidelity", "1h".into()),
    ];
    let raw_pnl = api.get("/v2/user-pnl", &query, state)?;
    let stats = pnl(&raw_pnl, &config.source_wallet, w)?;
    let final_status = api.get("/v2/status", &[], state)?;
    freshness(&final_status, Utc::now().timestamp(), w.end_exclusive)?;
    Ok((
        Report {
            schema_version: 1,
            account: config.account.clone(),
            window: w.clone(),
            generated_at: Utc::now().timestamp(),
            activity: a,
            pnl: stats,
            activity_pages: pages,
            two_pass_verified: true,
        },
        json!(rows),
        raw_pnl,
        final_status,
    ))
}
pub fn run(options: Options) -> Result<()> {
    let config: Config =
        serde_json::from_slice(&fs::read(options.config).context("cannot read report config")?)
            .map_err(|_| anyhow::anyhow!("invalid report configuration"))?;
    ensure!(config.account == "bilberry", "unexpected report account");
    let wallet = &config.source_wallet;
    ensure!(
        wallet.starts_with("0x")
            && wallet.len() == 42
            && wallet[2..].bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid report account identity"
    );
    let first = window(&config.first_report_date)?;
    fs::create_dir_all(&options.state)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(options.state.join("process.lock"))?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("another daily report process is running"))?;
    let tg: Option<Telegram> = if options.send {
        Some(
            serde_json::from_slice(&fs::read(
                options
                    .telegram
                    .context("missing Telegram credential file")?,
            )?)
            .map_err(|_| anyhow::anyhow!("invalid Telegram credential file"))?,
        )
    } else {
        None
    };
    let due = latest_due(Utc::now())?;
    let windows = if let Some(ref date) = options.date {
        let w = window(date)?;
        ensure!(
            w.end_exclusive <= Utc::now().timestamp(),
            "cannot report an unfinished day"
        );
        vec![w]
    } else if !options.send {
        vec![due]
    } else {
        let mut result = Vec::new();
        let mut start = first.start;
        while start <= due.start {
            let date = chrono::DateTime::from_timestamp(start, 0)
                .context("invalid scheduled day")?
                .with_timezone(&crate::jst())
                .date_naive()
                .to_string();
            let w = window(&date)?;
            if !net::sent(&options.state.join(&date).join("delivery-report.json"))? {
                result.push(w);
            }
            start += 86400;
        }
        result
    };
    let mut api = Api::public()?;
    let mut attempted = 0;
    let mut needs_attention = false;
    for w in windows {
        let dir = options.state.join(&w.date);
        let delivery = dir.join("delivery-report.json");
        if net::sent(&delivery)? {
            println!("{}", json!({"date":w.date,"status":"already_sent"}));
            continue;
        }
        if let Some(d) = net::read_delivery(&delivery)? {
            if matches!(d.state.as_str(), "pending" | "unknown") {
                eprintln!(
                    "{}",
                    json!({"date":w.date,"status":"delivery_needs_review"})
                );
                needs_attention = true;
                continue;
            }
        }
        if attempted >= 7 {
            break;
        }
        attempted += 1;
        let (report, rows, raw_pnl, status) = match gather(&mut api, &config, &w, &options.state) {
            Ok(v) => v,
            Err(error) => {
                // All returned error descriptions are local constants; never print response bodies or URLs.
                net::write_json(
                    &dir.join("collection-error.json"),
                    &json!({"at":Utc::now().timestamp(),"reason":error.to_string()}),
                )?;
                if let Some(ref tg) = tg {
                    let message = format!(
                        "⚠️ bilberry『跟單目標』日報暫緩\n{}｜日本時間 00:00～24:00\n\n官方資料尚未通過完整性檢查，暫不發布金額與獲利數字。主機會繼續重試，資料齊全後補送；缺值不會當成零。",
                        w.date
                    );
                    if let Err(e) = net::send_once(tg, &message, &dir.join("delivery-alert.json")) {
                        eprintln!(
                            "{}",
                            json!({"date":w.date,"status":"alert_unconfirmed","reason":e.to_string()})
                        );
                    }
                }
                eprintln!(
                    "{}",
                    json!({"date":w.date,"status":"data_unavailable","reason":error.to_string()})
                );
                needs_attention = true;
                continue;
            }
        };
        let message = report.message();
        net::write_json(&dir.join("source-activity.json"), &rows)?;
        net::write_json(&dir.join("source-pnl.json"), &raw_pnl)?;
        net::write_json(&dir.join("source-freshness.json"), &status)?;
        net::write_json(&dir.join("report.json"), &report)?;
        net::atomic(&dir.join("message.txt"), message.as_bytes())?;
        if let Some(ref tg) = tg {
            if let Err(e) = net::send_once(tg, &message, &delivery) {
                eprintln!(
                    "{}",
                    json!({"date":w.date,"status":"delivery_unconfirmed","reason":e.to_string()})
                );
                needs_attention = true;
                continue;
            }
        }
        println!(
            "{}",
            json!({"date":w.date,"status":if options.send{"sent"}else{"preview"},
            "buy_cash":report.activity.buy_cash,"operations":report.activity.operations,
            "realized_snapshot_delta":report.pnl.realized_delta,"source_fidelity":report.pnl.source_fidelity,
            "pages":report.activity_pages,"two_pass_verified":true})
        );
        if !options.send {
            println!("{message}");
        }
    }
    ensure!(
        !needs_attention,
        "one or more reports need retry or delivery review"
    );
    println!(
        "{}",
        json!({"status":"complete","public_read_requests":api.requests})
    );
    Ok(())
}
