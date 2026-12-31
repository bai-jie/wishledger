#!/usr/bin/env bash
# 隔着慢的网络打开另一台的首页要多久：两台都是真的常驻进程，中间的线来回慢 0.2 秒（经中转大约这样）。说明见 README.md。
# 用法：open.sh <wishledger 程序> [那一台的程序，版本可以不同] [来回多少毫秒]
set -eu
if [ "$1" != --inside ]; then
  exec unshare --user --map-root-user --net --mount --pid --fork --mount-proc \
    "$0" --inside "$(realpath "$1")" "$(realpath "${2:-$1}")" "${3:-200}"
fi
apps=$(dirname "$0")/../../apps
dir=$(mktemp -d)
trap 'rm -r "$dir"' EXIT
declare -A pid
machine() { # 名字 地址
  unshare --net sleep 1000 &
  pid[$1]=$!
  until [ "$(readlink "/proc/${pid[$1]}/ns/net")" != "$(readlink /proc/self/ns/net)" ]; do sleep 0.01; done
  ip link add "to-$1" type veth peer name eth0 netns "${pid[$1]}"
  ip link set "to-$1" master wifi up
  at "$1" ip link set lo up
  at "$1" ip addr add "$2/24" dev eth0
  at "$1" ip link set eth0 up
  at "$1" tc qdisc add dev eth0 root netem delay "$((half))ms"
}
at() { local name=$1; shift; nsenter --net="/proc/${pid[$name]}/ns/net" "$@"; }
serve() { # 名字 程序
  mkdir -p "$dir/$1/home"
  at "$1" "$2" --home "$dir/$1/home" --data-dir "$dir/$1/data" serve 2>"$dir/$1/log" &
  for _ in $(seq 200); do "$2" --home "$dir/$1/home" --data-dir "$dir/$1/data" apps >/dev/null 2>&1 && return; sleep 0.1; done
  cat "$dir/$1/log"; exit 1
}
one=$2 other=$3 half=$(($4 / 2))
ip link add wifi type bridge
ip link set wifi up
machine laptop 192.168.1.2
machine desk 192.168.1.3
read -r _ device < <("$one" __try-link pair "笔记本=$dir/laptop/data" "书房电脑=$dir/desk/data" \
  --one-at 192.168.1.2 --other-at 192.168.1.3 | tr '\n' ' ')
serve desk "$other"
desk() { "$other" --home "$dir/desk/home" --data-dir "$dir/desk/data" --json "$@"; }
for app in todo expense; do
  desk install "$apps/$app" >/dev/null
  desk agree $app "$(desk permissions $app | python3 -c 'import json, sys; print(json.load(sys.stdin)["data"]["one_step"])')" >/dev/null
done
serve laptop "$one"
url=$("$one" --home "$dir/laptop/home" --data-dir "$dir/laptop/data" ui --no-open | grep -o 'http://[^ ]*')
at laptop python3 -I "$(dirname "$0")/open.py" "$url" "$device"
