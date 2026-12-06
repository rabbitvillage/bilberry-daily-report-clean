#!/bin/sh
set -eu
# Only run inside this release's source directory, with a dedicated build root.
: "${REPORT_BUILD_ROOT:?dedicated report build directory required}"
export CARGO_HOME="$REPORT_BUILD_ROOT/cargo"
export CARGO_TARGET_DIR="$REPORT_BUILD_ROOT/target"
export CARGO_BUILD_JOBS=1
export CARGO_INCREMENTAL=0
export PATH="${RUSTUP_CARGO_BIN:-$HOME/.cargo/bin}:$PATH"
if [ ! -f Cargo.lock ]; then cargo generate-lockfile; fi
# Formatting is checked before upload; the host toolchain has no rustfmt component.
cargo test --locked --all-targets --jobs 1
cargo build --locked --bin bilberry-daily-report --jobs 1
install -m 0755 "$CARGO_TARGET_DIR/debug/bilberry-daily-report" ../bin/bilberry-daily-report
