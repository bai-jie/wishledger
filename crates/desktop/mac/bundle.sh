#!/bin/sh
# 在 Mac 上把编译好的两个程序装成 wishledger.app。没有正式签名，怎么打开见 README。
# 用法：crates/desktop/mac/bundle.sh 编译结果的目录 输出目录
#   例如 crates/desktop/mac/bundle.sh target/release dist
set -eu
[ $# = 2 ] || { sed -n '2,4s/^# //p' "$0" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
root=$here/../../..
built=$1
app=$2/wishledger.app
for f in wishledger wishledger-desktop; do
  [ -x "$built/$f" ] || { echo "没有 $built/$f，先编译" >&2; exit 1; }
done
# 只删自己上次做的
if [ -e "$app" ]; then
  [ -f "$app/Contents/MacOS/wishledger-desktop" ] || { echo "$app 不是上次做的，不覆盖" >&2; exit 1; }
  rm -r "$app"
fi
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# 帮手程序就是 wishledger 自己。桌面版在同一个目录里找它
cp "$built/wishledger" "$built/wishledger-desktop" "$app/Contents/MacOS/"
cp "$root/LICENSE" "$app/Contents/Resources/LICENSE.txt"
python3 "$root/packaging/licenses.py" "$app/Contents/Resources/THIRD-PARTY-LICENSES.txt" "$(rustc -vV | sed -n 's/^host: //p')" "$root/Cargo.toml" "$here/../Cargo.toml"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/../Cargo.toml" | head -n 1)
# 苹果要纯数字：dev-2026-12-29-071205-60f1008 写成 20261229.71205
number=$(echo "${WISHLEDGER_BUILD:-}" | sed -n 's/^dev-\(....\)-\(..\)-\(..\)-0*\([0-9][0-9]*\)-.*/\1\2\3.\4/p')
sed "s/@VERSION@/$version/; s/@BUILD@/${number:-$version}/" "$here/Info.plist" >"$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

# 图标：原图是 256×256，更大的尺寸系统自己放大
set=$(mktemp -d)/icon.iconset
mkdir "$set"
for s in 16 32 128 256; do
  sips -z $s $s "$here/../icons/icon.png" --out "$set/icon_${s}x${s}.png" >/dev/null
done
sips -z 32 32 "$here/../icons/icon.png" --out "$set/icon_16x16@2x.png" >/dev/null
sips -z 64 64 "$here/../icons/icon.png" --out "$set/icon_32x32@2x.png" >/dev/null
cp "$here/../icons/icon.png" "$set/icon_128x128@2x.png"
iconutil -c icns "$set" -o "$app/Contents/Resources/icon.icns"
rm -r "$(dirname "$set")"

# 只在本机有效的临时签名（-）：Apple 芯片上没有签名的不能运行，通知也要靠它认出是哪个程序。
# 先签里面的，再签整个
codesign --force --sign - --identifier io.github.wishledger.wishledger.cli "$app/Contents/MacOS/wishledger"
codesign --force --sign - "$app"
codesign --verify --strict --verbose=1 "$app"
echo "$app"
