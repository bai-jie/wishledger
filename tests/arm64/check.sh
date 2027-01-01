#!/bin/sh
# 在 arm64 上跑安卓的静态程序：安卓给堆指针打标记，x86_64 的模拟器上没有，见 docs/design/android.md
# 用法：check.sh <wishledger> <wishledger_core 的单元测试程序> <附带应用的目录>
set -eu
cli=$1 tests=$2 apps=$3
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
bad=0
# 类型检查，在沙箱里跑例子
for a in "$apps"/*/; do
  if "$cli" --data-dir "$t/data" --home "$t" check "$a" > "$t/out" 2>&1 < /dev/null; then
    echo "通过 $(basename "$a")"
  else
    bad=1
    echo "没通过 $(basename "$a")"
    tail -5 "$t/out"
  fi
done
# 安卓的程序默认用 /data/local/tmp，这里没有
export TMPDIR=$t
# 解图片、WASM 引擎；设备互联：安全层、关起来的网络进程，和真的 iroh 自己连自己
"$tests" --test-threads=2 picture:: sandbox::engine::tests::the_engine_can link:: || bad=1
"$cli" __try-link cost --megabytes 4 || bad=1
exit $bad
