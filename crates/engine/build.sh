#!/bin/sh
# 重新生成 crates/core/src/sandbox/engine.wasm。改了这个目录里的任何文件后都要运行，再一起提交；
# 忘了的话 core 的测试会报错。固定了工具链的版本，结果应当逐字节相同，CI 会核对。
#
# 需要 rustup。rquickjs 会从 GitHub 下载 wasi-sdk；已经有的话用环境变量 WASI_SDK 指定目录。
set -eu
cd "$(dirname "$0")"
unset CARGO_TARGET_DIR
TOOLCHAIN=1.101.0
rustup toolchain install "$TOOLCHAIN" --profile minimal --no-self-update --target wasm32-wasip1
# 栈要比 QuickJS 自己的上限大；路径不写进结果
export CARGO_ENCODED_RUSTFLAGS="$(printf '%s\037' \
    -Clink-arg=-zstack-size=4194304 \
    "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo")--remap-path-prefix=$PWD=/engine"
export CFLAGS_wasm32_wasip1="-ffile-prefix-map=$PWD=/engine"
cargo "+$TOOLCHAIN" build -j2 --locked --release --target wasm32-wasip1
cp "target/wasm32-wasip1/release/engine.wasm" ../core/src/sandbox/engine.wasm
cat Cargo.toml Cargo.lock build.sh src/main.rs | shasum -a 256 | cut -d' ' -f1 > ../core/src/sandbox/engine.sources
