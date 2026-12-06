# bilberry-daily-report

A small Rust command-line job that builds a once-a-day activity report for one public Polymarket
account (the "bilberry" copy-trading target) and optionally sends it to a Telegram chat.
It only reads the public Polymarket Data API. It has no trading client and never places orders.

## What it does

- Computes the report window as a Japan-time calendar day (00:00 to 24:00 JST); the latest due day
  becomes available at 09:00 JST.
- Checks the public `/v2/status` freshness endpoint before and after collecting data, and refuses to
  report while ingestion is lagging.
- Reads the full `/v2/activity` history for the day twice and compares an economics digest, so a
  partially indexed day is never reported.
- Reads `/v2/user-pnl` and reports realized PnL as the difference of two official day-boundary snapshots.
- Writes the raw sources, the report JSON and the message text into a per-day state directory.
- With `--send`, delivers the message to Telegram exactly once (durable delivery receipts, retry
  deadlines on rate limits, no automatic resend when the outcome is unknown) and back-fills missed days.

## Layout

```text
src/lib.rs        Report window, activity/PnL aggregation, freshness checks, message text
src/net.rs        HTTPS client, retry/cooldown handling, atomic state files, Telegram delivery
src/runner.rs     Orchestration, back-fill of missed days, process lock
src/main.rs       CLI argument parsing
tests/            Contract tests with synthetic data
deploy/           Example systemd service/timer, build and cleanup helpers, example config files
```

## Build and test

Requires Rust 1.93+ (edition 2024).

```bash
cargo test --locked
cargo build --release --locked
```

## Configuration

The binary is configured through JSON files, not environment variables:

```bash
cp deploy/config.example.json   config.json     # target account and first report date
cp deploy/telegram.example.json telegram.json   # only needed with --send
```

| File / field | Description |
| --- | --- |
| `config.json` `account` | Must be `bilberry` (safety check against the wrong config) |
| `config.json` `source_wallet` | The target account's public proxy wallet address (`0x` + 40 hex) |
| `config.json` `first_report_date` | First day (`YYYY-MM-DD`) to back-fill when sending |
| `telegram.json` `bot_token` | Telegram bot token from `@BotFather` |
| `telegram.json` `chat_id` | Destination chat id |

Environment variables used only by the optional helper scripts (see `.env.example`):

| Variable | Used by | Description |
| --- | --- | --- |
| `REPORT_BUILD_ROOT` | `deploy/build.sh` | Dedicated disposable build directory (required) |
| `RUSTUP_CARGO_BIN` | `deploy/build.sh` | Directory containing `cargo` (default `$HOME/.cargo/bin`) |
| `REPORT_INSTALL_ROOT` | `deploy/cleanup-build.py` | Install root (default `/opt/bilberry-daily-report`) |

## Usage

```bash
# Preview the latest due day without sending
bilberry-daily-report --config config.json --state-dir ./state

# Preview a specific finished day
bilberry-daily-report --config config.json --state-dir ./state --date 2026-09-20

# Send all unsent days since first_report_date (at most 7 per run)
bilberry-daily-report --config config.json --state-dir ./state --send --telegram-credentials telegram.json
```

`deploy/bilberry-daily-report.service` and `.timer` show a hardened systemd setup that passes the
two JSON files in via `LoadCredential=` and runs daily at 09:00 Asia/Tokyo with a 15-minute retry.

## License

MIT, see [LICENSE](LICENSE).

---

## 繁體中文說明

bilberry 日報：用 Rust 寫的每日排程小工具，讀取 Polymarket 公開資料 API，替一個公開帳號（跟單目標 bilberry）
產生日本時間一整天的活動日報（買入金額、操作次數、事件數、已實現損益快照差額），可選擇送到 Telegram。
程式沒有任何下單功能，只讀公開資料；資料不完整或還沒追上時會拒絕出報告，不會把缺值當成零。

設定方式：複製 `deploy/config.example.json` 與 `deploy/telegram.example.json`，填入目標錢包、起始日期、
Telegram bot token 與 chat id。測試：`cargo test --locked`。
