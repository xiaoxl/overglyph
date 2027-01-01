#!/bin/sh
# Makes the WebAssembly part of the VS Code extension on a GitHub runner for Windows.
set -e
version=$(sed -n 's/^wasm-bindgen = "=\(.*\)"/\1/p' crates/foliosync-web/Cargo.toml)
name="wasm-bindgen-$version-x86_64-pc-windows-msvc"
rustup target add wasm32-unknown-unknown
curl -fsSL --retry 3 "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$version/$name.tar.gz" |
    tar -xz -C "$(cygpath "$RUNNER_TEMP")"
PATH="$(cygpath "$RUNNER_TEMP")/$name:$PATH" sh editors/vscode/web.sh
