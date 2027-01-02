#!/bin/sh
# Makes the WebAssembly part of the PDF window. Needs the target wasm32-unknown-unknown and wasm-bindgen-cli 0.2.130.
set -e
cd "$(dirname "$0")/../.."
# The names are needed by wasm-bindgen, which removes them afterwards
export CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_LTO=true CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
RUSTFLAGS="-C target-feature=+simd128" cargo build --release --locked -p foliosync-web --target wasm32-unknown-unknown
wasm-bindgen --target no-modules --no-typescript --remove-name-section --remove-producers-section \
    --out-dir editors/vscode/out/web --out-name foliosync target/wasm32-unknown-unknown/release/foliosync_web.wasm
