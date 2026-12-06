use anyhow::{Context, Result};
use bilberry_daily_report::runner::{Options, run};
use std::{env, path::PathBuf};
fn main() {
    if let Err(e) = entry() {
        eprintln!(
            "{}",
            serde_json::json!({"status":"failed","reason":format!("{e:#}")})
        );
        std::process::exit(1);
    }
}
fn entry() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut config = None;
    let mut state = None;
    let mut telegram = None;
    let mut date = None;
    let mut send = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config = Some(PathBuf::from(
                    args.next().context("--config requires a path")?,
                ))
            }
            "--state-dir" => {
                state = Some(PathBuf::from(
                    args.next().context("--state-dir requires a path")?,
                ))
            }
            "--telegram-credentials" => {
                telegram = Some(PathBuf::from(
                    args.next()
                        .context("--telegram-credentials requires a path")?,
                ))
            }
            "--date" => date = Some(args.next().context("--date requires YYYY-MM-DD")?),
            "--send" => send = true,
            "--help" => {
                println!(
                    "bilberry-daily-report --config FILE --state-dir DIR [--date YYYY-MM-DD] [--send --telegram-credentials FILE]"
                );
                return Ok(());
            }
            _ => anyhow::bail!("unknown command option"),
        }
    }
    run(Options {
        config: config.context("missing --config")?,
        state: state.context("missing --state-dir")?,
        telegram,
        date,
        send,
    })
}
