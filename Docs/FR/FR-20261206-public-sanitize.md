# FR-20261206 公開版去敏感化

## 1. 改了什麼
- 移除 `NOTE-RETIRED.md`（含主機商名稱、主機上的安裝與設定路徑、雲端備份位置）。
- 移除備份檔 `Cargo.lock.before-query`。
- `deploy/build.sh`：cargo 路徑由寫死的 root 家目錄改為 `RUSTUP_CARGO_BIN` 環境變數（預設 `$HOME/.cargo/bin`）。
- `deploy/cleanup-build.py`：安裝根目錄改由 `REPORT_INSTALL_ROOT` 環境變數提供（預設值與原本相同）。
- 新增 `deploy/config.example.json`、`deploy/telegram.example.json`（只有佔位字）與 `.env.example`。
- 新增英文為主、附繁體中文的 `README.md`，以及 `LICENSE`（MIT）；`.gitignore` 補上 .env、*.db、*.sqlite、實際設定檔與狀態資料夾。

## 2. 為什麼要改
準備以全新歷史公開成 `rabbitvillage/bilberry-daily-report-clean`，不可帶出主機商、主機路徑、備份位置等維運細節。

## 3. 修改前行為
`build.sh` 只能在以 root 安裝 Rust 的主機上找到 cargo；`cleanup-build.py` 固定清理 `/opt/bilberry-daily-report` 底下的建置資料夾；沒有設定檔範例。

## 4. 修改後行為
`build.sh` 依 `RUSTUP_CARGO_BIN` 或執行者自己的 `$HOME/.cargo/bin` 找 cargo；`cleanup-build.py` 未設定環境變數時行為與原本完全相同。日報程式本身（src/、tests/）沒有任何修改。

## 5. 影響檔案
`deploy/build.sh`、`deploy/cleanup-build.py`、`deploy/config.example.json`、`deploy/telegram.example.json`、`.env.example`、`.gitignore`、`README.md`、`LICENSE`、`Docs/FR/FR-20261206-public-sanitize.md`；移除 `NOTE-RETIRED.md`、`Cargo.lock.before-query`。

## 6. 是否影響交易、下單、風控或資料判斷
不影響。本程式沒有下單功能；報表計算、資料完整性檢查、Telegram 發送邏輯完全未改動，`cargo test` 全數通過。
