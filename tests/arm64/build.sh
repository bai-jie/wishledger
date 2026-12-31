#!/usr/bin/env bash
# 编译 check.sh 要的两个程序：安卓 arm64，静态链接，不用安卓系统就能跑
# 用法：build.sh <NDK 的目录> <放到哪里>
set -euo pipefail
bin=$1/toolchains/llvm/prebuilt/linux-x86_64/bin
clang=$bin/aarch64-linux-android33-clang
export ANDROID_NDK_ROOT=$1 CC_aarch64_linux_android=$clang CXX_aarch64_linux_android=$clang++ AR_aarch64_linux_android=$bin/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$clang
# 新的 NDK 的 libc.a 自带一份 Rust 标准库，和我们的重名；它还要编译器的 builtins
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C target-feature=+crt-static -C link-arg=-Wl,--allow-multiple-definition -C link-arg=$("$clang" -print-libgcc-file-name)"
# 静态链接后 getrandom 这个库找不到系统的函数，会改成打开 /dev/urandom，网络进程关起来以后打不开；动态链接的不会
CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS+=' --cfg getrandom_backend="linux_getrandom"'
# 不优化的话，在模拟的机器里类型检查会超时
export CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_PROFILE_DEV_DEBUG=0
mkdir -p "$2"
built() { # 用 cargo 编译，把那个程序去掉符号放到 $1
  local from
  from=$(cargo "${@:2}" --locked --target aarch64-linux-android --message-format=json-render-diagnostics |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1)
  "$bin/llvm-strip" -o "$1" "$from"
}
built "$2/wishledger" build -p wishledger
built "$2/tests" test -p wishledger-core --lib --no-run
