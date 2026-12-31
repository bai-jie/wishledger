#!/usr/bin/env bash
# 端口转发：两台真的常驻进程，中间的线来回慢几毫秒，局域网里还有第三台。说明见 README.md。
# 用法：ports.sh <wishledger 程序> [来回多少毫秒]
set -eu
if [ "$1" != --inside ]; then
  # 有从属的用户编号时，里面能换成别的用户
  more=(--map-auto)
  unshare --user --map-root-user --map-auto true 2>/dev/null || more=()
  exec unshare --user --map-root-user "${more[@]}" --net --mount --pid --fork --mount-proc "$0" --inside "$(realpath "$1")" "${2:-20}"
fi
here=$(dirname "$0")
dir=$(mktemp -d)
trap 'rm -r "$dir"' EXIT
declare -A pid
at() { local name=$1; shift; nsenter --net="/proc/${pid[$name]}/ns/net" "$@"; }
machine() { # 名字 地址
  unshare --net sleep 1000 &
  pid[$1]=$!
  until [ "$(readlink "/proc/${pid[$1]}/ns/net")" != "$(readlink /proc/self/ns/net)" ]; do sleep 0.01; done
  ip link add "to-$1" type veth peer name eth0 netns "${pid[$1]}"
  ip link set "to-$1" master wifi up
  at "$1" ip link set lo up
  at "$1" ip addr add "$2/24" dev eth0
  at "$1" ip link set eth0 up
}
program=$2 slow=$3
run() { local name=$1; shift; "$program" --home "$dir/$name/home" --data-dir "$dir/$name/data" "$@"; }
serve() {
  mkdir -p "$dir/$1/home"
  at "$1" "$program" --home "$dir/$1/home" --data-dir "$dir/$1/data" serve >/dev/null 2>"$dir/$1/log" &
  for _ in $(seq 200); do [ -S "$dir/$1/data/socket" ] && return; sleep 0.1; done
  cat "$dir/$1/log"; exit 1
}
# 打开一条，只要地址
open() { run laptop ports open 书房电脑 "$1" | sed -n "/^$1  /{n;s/.*填 \([^；]*\)；.*/\1/p}"; }

ip link add wifi type bridge
ip link set wifi up
machine laptop 192.168.1.2
machine desk 192.168.1.3
machine nas 192.168.1.9
at laptop tc qdisc add dev eth0 root netem delay "${slow}ms" 2>/dev/null || echo "（没有 netem，不加延迟）"
serve desk
serve laptop
python3 -I "$here/pair.py" "$dir/laptop" "$dir/desk" >/dev/null
desk=$(run laptop --json devices | python3 -Ic 'import json, sys; print(json.load(sys.stdin)["data"]["devices"][0]["name"])')
[ "$desk" = 书房电脑 ] || run laptop devices rename "$desk" 书房电脑 >/dev/null
at desk python3 -I "$here/ports.py" serve &
at nas python3 -I "$here/ports.py" serve &
run desk ports add 回声 7000 --for 笔记本 >/dev/null
run desk ports add 局域网 7000 --host 192.168.1.9 --for 笔记本 >/dev/null
at laptop python3 -I "$here/ports.py" measure "$(open 回声)" "$(open 局域网)" 192.168.1.3:7000

echo '-- 别的用户连不上打开的端口'
other=(setpriv --reuid 1 --regid 1 --clear-groups)
at laptop python3 -I "$here/ports.py" one "$(open 回声)"
if ! "${other[@]}" true 2>/dev/null; then echo '（换不了用户，跳过）'
elif at laptop "${other[@]}" python3 -I - one "$(open 回声)" <"$here/ports.py" 2>/dev/null; then echo 连上了; exit 1
else echo 连不上; fi

echo '-- 断网 3 秒，正开着的一条要接着能用'
at laptop python3 -I "$here/ports.py" hold "$(open 回声)" "$dir/held" &
holding=$!
until [ -e "$dir/held" ]; do sleep 0.1; done
at laptop ip link set eth0 down
sleep 3
at laptop ip link set eth0 up
wait $holding

echo '-- 断网 12 秒，正开着的本地那一头要断开，网好了以后重新连得上'
at laptop python3 -I "$here/ports.py" hold "$(open 回声)" "$dir/held12" cut &
holding=$!
until [ -e "$dir/held12" ]; do sleep 0.1; done
at laptop ip link set eth0 down
sleep 12
at laptop ip link set eth0 up
wait $holding
at laptop python3 -I "$here/ports.py" again "$(open 回声)"

echo '-- 断网时收回，网好了以后不能还通着'
at laptop python3 -I "$here/ports.py" hold "$(open 回声)" "$dir/held2" cut &
holding=$!
until [ -e "$dir/held2" ]; do sleep 0.1; done
at laptop ip link set eth0 down
run desk ports revoke 回声 笔记本 >/dev/null
sleep 3
at laptop ip link set eth0 up
wait $holding
echo '-- 自己的中转连不到，停了以后别的程序用同一个端口又连得到'
n=0
for host in 127.0.0.1 ::1 192.168.1.3; do
  n=$((n + 1))
  run desk ports add "中转$n" 7443 --host $host --for 笔记本 >/dev/null
done
until run laptop ports | grep -q 中转3; do sleep 0.3; done
run desk relay on --address 8.8.4.4 --port 7443 >/dev/null
at desk python3 -Ic 'import socket; socket.create_connection(("127.0.0.1", 7443), 5)' # 真的在听
# 打开中转时它的网络会重新打开，刚开始可能连不上；要等到三条都明说不许，中间一次也不能通
at_1=$(open 中转1) at_2=$(open 中转2) at_3=$(open 中转3)
for _ in $(seq 60); do
  for to in "$at_1" "$at_2" "$at_3"; do
    if at laptop python3 -I "$here/ports.py" one "$to" 2>/dev/null; then echo "连到了自己的中转（$to）"; exit 1; fi
  done
  refused=$(run laptop ports | grep -c '不许连这个地址' || true)
  [ "$refused" = 3 ] && break
  sleep 0.5
done
[ "$refused" = 3 ] || { echo "三条里只有 $refused 条说不许"; run laptop ports; exit 1; }
echo 三条都不许
run desk relay off >/dev/null
at desk python3 -I "$here/ports.py" serve 7443 &
at laptop python3 -I "$here/ports.py" again "$at_1"

echo 全部通过
