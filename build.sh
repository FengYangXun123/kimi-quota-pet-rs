#!/usr/bin/env bash
# Local D: build helper (for this workstation). Standard users can just run: cargo build --release
export RUSTUP_HOME="${RUSTUP_HOME:-D:\rust\rustup}"
export CARGO_HOME="${CARGO_HOME:-D:\rust\cargo}"
export TEMP="${RUST_BUILD_TEMP:-D:\rust\temp}"
export TMP="$TEMP"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-D:/rust/target/kimi-quota-pet}"
MINGW_BIN='/d/rust/mingw-bin/mingw64/bin'
if [ -d "$MINGW_BIN" ]; then
    export PATH="/d/rust/cargo/bin:$MINGW_BIN:$PATH"
else
    export PATH="/d/rust/cargo/bin:$PATH"
fi
mkdir -p /d/rust/temp
exec cargo "$@"
