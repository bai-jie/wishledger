#!/bin/bash
# 把编译好的两个程序打成 deb 和 tar.gz。
# 用法：linux.sh 放着 wishledger 和 wishledger-desktop 的目录 输出目录
# 要在带 dpkg-dev、python3、cargo 的 Debian 或 Ubuntu 上运行，不需要 root。包只能装到编译它的系统或更新的系统上。
set -euo pipefail
export LC_ALL=C

bin=$(realpath "$1") out=$(realpath -m "$2")
root=$(realpath "$(dirname "$0")/../../..")
# 版本带上提交时间，新打的包才认得出比旧的新
number=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
build=${WISHLEDGER_BUILD:-$(cd "$root" && python3 packaging/dev_release.py name)}
version=$number~$build file=$number-$build
arch=$(dpkg --print-architecture)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
python3 "$root/packaging/licenses.py" "$work/licenses.txt" "$(rustc -vV | sed -n 's/^host: //p')" "$root/Cargo.toml" "$root/crates/desktop/Cargo.toml"

# 桌面版启动同一个目录里的 wishledger，两个要一起装
files() { # 目录 程序放在哪 其他的放在哪
  install -Dm755 -t "$1/$2" "$bin/wishledger" "$bin/wishledger-desktop"
  install -Dm644 -t "$1/$3/applications" "$root/crates/desktop/wishledger-desktop.desktop"
  install -Dm644 -t "$1/$3/mime/packages" "$root/crates/desktop/wishledger-app.xml"
  install -Dm644 "$root/crates/desktop/icons/icon.png" "$1/$3/icons/hicolor/256x256/apps/wishledger-desktop.png"
  install -Dm644 "$root/LICENSE" "$1/$3/doc/wishledger/copyright"
  install -Dm644 "$work/licenses.txt" "$1/$3/doc/wishledger/THIRD-PARTY-LICENSES.txt"
}

# deb：没有安装和卸载脚本，卸载只删这里装的文件，不碰用户的数据
deb=$work/deb
files "$deb" usr/bin usr/share
strip --strip-unneeded "$deb"/usr/bin/*
mkdir -p "$work/debian" "$deb/DEBIAN"
echo 'Source: wishledger' > "$work/debian/control" # dpkg-shlibdeps 要它在
depends=$(cd "$work" && dpkg-shlibdeps -O "$deb/usr/bin/wishledger" "$deb/usr/bin/wishledger-desktop")
depends=${depends#shlibs:Depends=}
cat > "$deb/DEBIAN/control" <<EOF
Package: wishledger
Version: $version
Architecture: $arch
Maintainer: wishledger <noreply@invalid>
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: $depends
Recommends: xdg-utils
Section: utils
Priority: optional
Description: make small apps from a sentence, and see what they do
 Command line and desktop app. Your data stays in ~/.local/share/wishledger
 when the package is removed.
EOF
dpkg-deb --root-owner-group -Zxz --build "$deb" "$out/wishledger_${file}_$arch.deb"

# tar.gz：给别的发行版，解开到 ~/.local 就能用
name=wishledger-$file-linux-$arch
files "$work/$name" bin share
strip --strip-unneeded "$work/$name"/bin/*
# 只放文件，不放目录：不然解开时会改掉 ~/.local/share 等已有目录的权限
(cd "$work" && find "$name" -type f -print0 | sort -z) |
  tar -C "$work" --null -T - --owner=0 --group=0 --numeric-owner -czf "$out/$name.tar.gz"
ls -l "$out"
