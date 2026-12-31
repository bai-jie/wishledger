#!/usr/bin/env bash
# 在一台 Linux 上模拟几种网络，两头各跑一个真的 wishledger。说明见 README.md。
# 用法：run.sh <wishledger 程序> [same] [cut] [moved] [apart]
set -u
apart=(unshare --user --map-root-user --net --mount --pid --fork --mount-proc)

if [ "$1" != --inside ]; then
  program=$(realpath "$1")
  shift
  [ $# -gt 0 ] || set -- same cut moved apart
  for tool in ip iptables nsenter unshare; do
    command -v $tool >/dev/null || { echo "跳过：没有 $tool"; exit 0; }
  done
  probe='ip link add x type bridge && ip link add type veth && iptables -t nat -L -n >/dev/null'
  why=$("${apart[@]}" sh -c "$probe" 2>&1) || { echo "跳过：这里建不了网络：$why"; exit 0; }
  out=$(mktemp -d)
  trap 'rm -r "$out"' EXIT
  # 互不相干，各在自己的网络里，同时跑
  for kind; do
    { timeout 90 "${apart[@]}" "$0" --inside "$program" "$kind" >"$out/$kind" 2>&1; echo $? >"$out/$kind.code"; } &
  done
  wait
  failed=0
  for kind; do
    code=$(cat "$out/$kind.code")
    if [ "$code" = 0 ]; then echo "== $kind 通过"; else echo "== $kind 没有通过（$code）"; failed=1; fi
    cat "$out/$kind"
  done
  exit $failed
fi

program=$2 kind=$3
log=$(mktemp -d)
trap 'rm -r "$log"' EXIT
declare -A pid

# 一台机器：它自己的网卡、地址、防火墙
machine() {
  unshare --net sleep 1000 &
  pid[$1]=$!
  until [ "$(readlink "/proc/${pid[$1]}/ns/net")" != "$(readlink /proc/self/ns/net)" ]; do sleep 0.01; done
  at "$1" ip link set lo up
}
at() {
  local name=$1
  shift
  nsenter --net="/proc/${pid[$name]}/ns/net" "$@"
}
# 把一台接到这里的交换机上：机器 网卡 交换机 地址
plug() {
  ip link add "$1-$2" type veth peer name "$2" netns "${pid[$1]}"
  ip link set "$1-$2" master "$3" up
  at "$1" ip addr add "$4/24" dev "$2"
  at "$1" ip link set "$2" up
  # 每一条线来回多 10 毫秒
  at "$1" tc qdisc add dev "$2" root netem delay 10ms 2>/dev/null || echo "（没有 netem，不加延迟）"
}
switch() { ip link add "$1" type bridge; ip link set "$1" up; }

if [ "$kind" = apart ]; then
  # 两个家用路由器，各有一台在后面，外面连不进来
  switch internet
  n=1
  for pair in "phone router-a" "computer router-b"; do
    read -r device router <<<"$pair"
    machine "$device"; machine "$router"
    plug "$router" wan internet "203.0.113.2$n"
    ip link add lan netns "${pid[$router]}" type veth peer name eth0 netns "${pid[$device]}"
    at "$router" ip addr add "192.168.1$n.1/24" dev lan; at "$router" ip link set lan up
    at "$device" ip addr add "192.168.1$n.2/24" dev eth0; at "$device" ip link set eth0 up
    at "$device" ip route add default via "192.168.1$n.1"
    at "$router" sh -c 'echo 1 > /proc/sys/net/ipv4/ip_forward'
    at "$router" iptables -t nat -A POSTROUTING -o wan -j MASQUERADE
    for chain in INPUT FORWARD; do
      at "$router" iptables -A $chain -i wan -m conntrack --ctstate NEW,INVALID -j DROP
    done
    n=2
  done
else
  switch wifi
  machine phone; machine computer
  plug phone eth0 wifi 192.168.1.2
  plug computer eth0 wifi 192.168.1.3
fi

at computer "$program" __try-link wait >"$log/wait" 2>&1 &
there=
for _ in $(seq 200); do
  there=$(sed -n "s/^wishledger __try-link to '\(.*\)'\$/\1/p" "$log/wait")
  [ -n "$there" ] && break
  sleep 0.1
done
[ -n "$there" ] || { echo "等的那一头没有准备好"; cat "$log/wait"; exit 1; }

to() { at phone "$program" __try-link to "$there" "$@" 2>&1 | tee "$log/to"; }
says() { grep -q "$1" "$log/to" || { echo "没有看到：$1"; exit 1; }; }
case $kind in
  same)
    to --seconds 3 --megabytes 32
    says '直连 192.168.1.3:'
    says '收 .* MB'
    ;;
  cut)
    { sleep 3; echo '-- 断网'; at phone ip link set eth0 down; sleep 12; at phone ip link set eth0 up; echo '-- 恢复'; } &
    to --seconds 25 --megabytes 8
    says '又连上了'
    says '收 .* MB'
    ;;
  moved)
    { sleep 3; echo '-- 换地址'; at phone ip addr flush dev eth0; sleep 1; at phone ip addr add 192.168.1.77/24 dev eth0; } &
    to --seconds 25 --megabytes 8
    says '收 .* MB'
    says '直连 192.168.1.3:'
    ;;
  apart)
    to --seconds 1 --megabytes 0
    says '没有做：连不上'
    ;;
esac
