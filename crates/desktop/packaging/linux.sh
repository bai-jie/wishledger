#!/bin/bash
# 把编译好的两个程序打成 deb 和 tar.gz。
# 用法：linux.sh 放着 wishledger 和 wishledger-desktop 的目录 输出目录 [版本]
# 要在带 dpkg-dev 的 Debian 或 Ubuntu 上运行，不需要 root。包只能装到编译它的系统或更新的系统上。
set -euo pipefail
export LC_ALL=C

bin=$(realpath "$1") out=$(realpath -m "$2")
root=$(realpath "$(dirname "$0")/../../..")
# 版本带上日期和提交，新打的包才认得出比旧的新
version=${3:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)~git$(date -u +%Y%m%d%H%M).$(git -C "$root" rev-parse --short=8 HEAD)}
arch=$(dpkg --print-architecture)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

# 桌面版启动同一个目录里的 wishledger，两个要一起装
files() { # 目录 程序放在哪 其他的放在哪
  install -Dm755 -t "$1/$2" "$bin/wishledger" "$bin/wishledger-desktop"
  install -Dm644 -t "$1/$3/applications" "$root/crates/desktop/wishledger-desktop.desktop"
  install -Dm644 "$root/crates/desktop/icons/icon.png" "$1/$3/icons/hicolor/256x256/apps/wishledger-desktop.png"
  # 程序里内嵌了 tsrs 和 Adobe 的编码表，要带上它们的许可证
  install -Dm644 "$root/crates/core/licenses/tsrs/LICENSE" "$1/$3/doc/wishledger/tsrs-LICENSE"
  install -Dm644 "$root/crates/core/licenses/tsrs/NOTICE" "$1/$3/doc/wishledger/tsrs-NOTICE"
  install -Dm644 "$root/crates/core/licenses/adobe-cmap/LICENSE" "$1/$3/doc/wishledger/adobe-cmap-LICENSE"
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
Homepage: https://github.com/bai-jie/wishledger
Description: make small apps from a sentence, and see what they do
 Command line and desktop app. Your data stays in ~/.local/share/wishledger
 when the package is removed.
EOF
dpkg-deb --root-owner-group -Zxz --build "$deb" "$out/wishledger_${version}_$arch.deb"

# tar.gz：给别的发行版，解开到 ~/.local 就能用
name=wishledger-$version-linux-$arch
files "$work/$name" bin share
strip --strip-unneeded "$work/$name"/bin/*
# 只放文件，不放目录：不然解开时会改掉 ~/.local/share 等已有目录的权限
(cd "$work" && find "$name" -type f -print0 | sort -z) |
  tar -C "$work" --null -T - --owner=0 --group=0 --numeric-owner -czf "$out/$name.tar.gz"
ls -l "$out"
