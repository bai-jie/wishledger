#!/usr/bin/env bash
# 打安卓的安装包：android/build.sh <架构>=<编译好的 wishledger> …，结果是 android/build/wishledger.apk
#   android/build.sh x86_64=target/x86_64-linux-android/debug/wishledger arm64-v8a=target/aarch64-linux-android/debug/wishledger
# 要 ANDROID_HOME（build-tools 和 platforms）、JAVA_HOME、PATH 里有 kotlinc、python3、cargo。
# 签名用 WISHLEDGER_KEYSTORE，密码在 WISHLEDGER_KEYSTORE_PASSWORD；没有就在 build/ 里造一个只能自己试的。
set -euo pipefail
[ $# -gt 0 ] || { sed -n '2,5s/^# \?//p' "$0"; exit 2; }
root=$(dirname "$(dirname "$(realpath "$0")")")
libs=()
for a in "$@"; do libs+=("${a%%=*}=$(realpath "${a#*=}")"); done

# 有的手机一页内存 16 KB，64 位程序的各段没有按它对齐就运行不了
number() { od -An -v -tu"$3" -j"$2" -N"$3" "$1" | tr -d ' '; }
for l in "${libs[@]}"; do
  f=${l#*=}
  [ "$(od -An -tx1 -N5 "$f" | tr -d ' ')" = 7f454c4602 ] || { echo "$f 不是 64 位的程序" >&2; exit 1; }
  start=$(number "$f" 32 8) size=$(number "$f" 54 2) count=$(number "$f" 56 2)
  for ((i = 0; i < count; i++)); do
    at=$((start + i * size))
    if [ "$(number "$f" $at 4)" = 1 ] && [ $(($(number "$f" $((at + 48)) 8) % 16384)) != 0 ]; then
      echo "$f 没有按 16 KB 对齐，换 r28 以上的 NDK 编译" >&2
      exit 1
    fi
  done
done
cd "$root/android"
tools=$(printf '%s\n' "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
platform=$ANDROID_HOME/platforms/android-37.0/android.jar
stdlib=$(dirname "$(dirname "$(realpath "$(command -v kotlinc)")")")/lib/kotlin-stdlib.jar
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
# 版本号是从 2026 年起的秒数，后来的总是更大，2092 年前不会超过上限；试用版用名字里的提交时间，自己编译的用现在
time=$(date +%s)
if [ -n "${WISHLEDGER_BUILD:-}" ]; then
  [[ $WISHLEDGER_BUILD =~ ^dev-([0-9]{4}-[0-9]{2}-[0-9]{2})-([0-9]{2})([0-9]{2})([0-9]{2})- ]] || { echo "看不懂 WISHLEDGER_BUILD：$WISHLEDGER_BUILD" >&2; exit 1; }
  time=$(date -u -d "${BASH_REMATCH[1]} ${BASH_REMATCH[2]}:${BASH_REMATCH[3]}:${BASH_REMATCH[4]}" +%s)
  version=$version-$WISHLEDGER_BUILD
fi
code=$((time - 1767225600))

keys=build/test.p12
b=build/work
rm -rf $b && mkdir -p $b/{java,classes,dex,apk/lib,apk/assets}
"$tools/aapt2" compile --dir res -o $b/res.zip
"$tools/aapt2" link -o $b/base.apk -I "$platform" --manifest AndroidManifest.xml --java $b/java --proguard $b/keep.pro \
  --min-sdk-version 33 --target-sdk-version 37 --version-name "$version" --version-code "$code" $b/res.zip
"$JAVA_HOME/bin/javac" -nowarn --release 17 -d $b/classes $b/java/io/github/wishledger/wishledger/R.java
# Kotlin 的编译器自己找标准库；-Werror 让用错的接口过不去
kotlinc -Werror -jvm-target 17 -cp "$platform:$b/classes" -d $b/classes src/io/github/wishledger/wishledger/*.kt
"$JAVA_HOME/bin/jar" cf $b/classes.jar -C $b/classes .
# R8：只留用到的标准库
"$JAVA_HOME/bin/java" -cp "$tools/lib/d8.jar" com.android.tools.r8.R8 --release --min-api 33 --lib "$platform" \
  --pg-conf keep.pro --pg-conf $b/keep.pro --output $b/dex $b/classes.jar "$stdlib"
cp $b/dex/classes.dex $b/apk/
for l in "${libs[@]}"; do
  mkdir -p "$b/apk/lib/${l%%=*}"
  cp "${l#*=}" "$b/apk/lib/${l%%=*}/libwishledger.so"
done
cp "$root/LICENSE" $b/apk/assets/
python3 "$root/packaging/licenses.py" $b/apk/assets/THIRD-PARTY-LICENSES.txt aarch64-linux-android "$root/Cargo.toml"
(cd $b/apk && "$JAVA_HOME/bin/jar" uf ../base.apk classes.dex lib assets)
"$tools/zipalign" -f -p 4 $b/base.apk $b/aligned.apk
if [ -z "${WISHLEDGER_KEYSTORE:-}" ]; then
  WISHLEDGER_KEYSTORE=$keys
  export WISHLEDGER_KEYSTORE_PASSWORD=only-for-testing
  [ -e $keys ] || "$JAVA_HOME/bin/keytool" -genkeypair -keystore $keys -storepass:env WISHLEDGER_KEYSTORE_PASSWORD \
    -alias wishledger -keyalg RSA -keysize 3072 -validity 10000 -dname CN=wishledger-test
fi
"$tools/apksigner" sign --ks "$WISHLEDGER_KEYSTORE" --ks-pass env:WISHLEDGER_KEYSTORE_PASSWORD --out build/wishledger.apk $b/aligned.apk
"$tools/apksigner" verify build/wishledger.apk
ls -l build/wishledger.apk
