#!/usr/bin/env bash
# 在一台 Linux 上模拟几种网络，两头各跑一个真的 wishledger。说明见 README.md。
# 用法：run.sh <wishledger 程序> [哪几种…]
set -u
apart=(unshare --user --map-root-user --net --mount --pid --fork --mount-proc)

if [ "$1" != --inside ]; then
  program=$(realpath "$1")
  shift
  [ $# -gt 0 ] || set -- same cut moved apart relayed hard tcponly gone stranger removed flood real realhard realtcp realhome whole wholehard
  for tool in ip iptables nsenter unshare; do
    command -v $tool >/dev/null || { echo "跳过：没有 $tool"; exit 0; }
  done
  probe='ip link add x type bridge && ip link add type veth && iptables -t nat -L -n >/dev/null'
  why=$("${apart[@]}" sh -c "$probe" 2>&1) || { echo "跳过：这里建不了网络：$why"; exit 0; }
  out=$(mktemp -d)
  trap 'rm -r "$out"' EXIT
  # 互不相干，各在自己的网络里，同时跑
  for kind; do
    { timeout 150 "${apart[@]}" "$0" --inside "$program" "$kind" >"$out/$kind" 2>&1; echo $? >"$out/$kind.code"; } &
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
# 假的公网用 44.0.113.*：留给文档的 203.0.113.* 不算公网地址，`relay on` 不收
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
# 在后台一直运行的用它，后面加 &：`$!` 就是那个程序。用 at 的话 `$!` 常常是外面一层 shell，停不了它
stay() {
  local name=$1
  shift
  exec nsenter --net="/proc/${pid[$name]}/ns/net" "$@"
}
# 把一台接到这里的交换机上：机器 网卡 交换机 地址
plug() { # 第五个是延迟，不写就是 10 毫秒
  ip link add "$1-$2" type veth peer name "$2" netns "${pid[$1]}"
  ip link set "$1-$2" master "$3" up
  at "$1" ip addr add "$4/24" dev "$2"
  at "$1" ip link set "$2" up
  # 每一条线来回多 10 毫秒
  at "$1" tc qdisc add dev "$2" root netem delay "${5:-10ms}" limit 10000 2>/dev/null || echo "（没有 netem，不加延迟）"
}
switch() { ip link add "$1" type bridge; ip link set "$1" up; }

home=(same cut moved)
if [[ ! " ${home[*]} " == *" $kind "* ]]; then
  # 两个家用路由器，各有一台在后面，外面连不进来
  switch internet
  n=1
  for pair in "phone router-a" "computer router-b"; do
    read -r device router <<<"$pair"
    machine "$device"; machine "$router"
    plug "$router" wan internet "44.0.113.2$n"
    if [[ $kind == realhome && $router == router-b ]]; then
      # 帮忙的那台也在这个家里，所以要一个交换机
      switch home
      ip link add home-r type veth peer name lan netns "${pid[$router]}"
      ip link add home-c type veth peer name eth0 netns "${pid[$device]}"
      ip link set home-r master home up; ip link set home-c master home up
    else
      ip link add lan netns "${pid[$router]}" type veth peer name eth0 netns "${pid[$device]}"
    fi
    at "$router" ip addr add "192.168.1$n.1/24" dev lan; at "$router" ip link set lan up
    at "$device" ip addr add "192.168.1$n.2/24" dev eth0; at "$device" ip link set eth0 up
    at "$device" ip route add default via "192.168.1$n.1"
    at "$router" sh -c 'echo 1 > /proc/sys/net/ipv4/ip_forward'
    # 有的路由器每连一个地方换一个端口，打不了洞
    each=
    [[ $router == router-b && $kind =~ ^(hard|removed|flood|realhard|wholehard)$ ]] && each=--random-fully
    at "$router" iptables -t nat -A POSTROUTING -o wan -j MASQUERADE $each
    if [[ $kind == realhome && $router == router-b ]]; then
      # 外面来的转给它；从家里连自己的公网地址，没有回音
      for p in tcp udp; do
        at "$router" iptables -t nat -A PREROUTING -i wan -p $p --dport 7443 -j DNAT --to 192.168.12.10
        at "$router" iptables -A FORWARD -i wan -p $p -d 192.168.12.10 --dport 7443 -j ACCEPT
      done
      at "$router" iptables -A INPUT -i lan -d 44.0.113.22 -j DROP
    fi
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

# 公网上帮忙连接的一台，前面有云服务商那种防火墙
wait=() to=()
if [ "$kind" = realhome ]; then
  machine vps
  plug vps eth0 home 192.168.12.10
  at vps ip route add default via 192.168.12.1
elif [[ ! " ${home[*]} apart " == *" $kind "* ]]; then
  machine vps
  plug vps wan internet 44.0.113.10 30ms
  protocols="tcp udp"
  [[ $kind == *tcp* ]] && protocols=tcp
  at vps iptables -P INPUT DROP
  at vps iptables -A INPUT -i lo -j ACCEPT
  at vps iptables -A INPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  for p in $protocols; do at vps iptables -A INPUT -p "$p" --dport 7443 -j ACCEPT; done
fi
if [[ ! " ${home[*]} apart real realhard realtcp realhome whole wholehard " == *" $kind "* ]]; then
  for d in phone computer; do "$program" __try-link key "$log/$d.key" >"$log/$d.pub"; done
  cat "$log/computer.pub" >"$log/allow"
  [ "$kind" = stranger ] || cat "$log/phone.pub" >>"$log/allow"
  stay vps "$program" __try-link relay 44.0.113.10 --allow "$log/allow" >"$log/relay" 2>&1 &
  relay=$!
  for _ in $(seq 200); do grep -q 名单里有 "$log/relay" && break; sleep 0.1; done
  grep -q 名单里有 "$log/relay" || { echo "中转没有准备好"; cat "$log/relay"; exit 1; }
  through=$(sed -n 's/^--relay //p' "$log/relay")
  wait=(--relay "$through" --key "$log/computer.key" --hide)
  to=(--relay "$through" --key "$log/phone.key")
  server=$(sed -n 's/^中转的进程 Some(\([0-9]*\)).*/\1/p' "$log/relay")
fi
# 中转的进程现在占多少内存、一共用了多少 CPU
used() {
  local kb ticks
  kb=$(sed -n 's/^VmRSS:[^0-9]*\([0-9]*\).*/\1/p' "/proc/$server/status")
  ticks=$(cut -d')' -f2 "/proc/$server/stat" | awk '{print $12 + $13}')
  echo "$1：中转占 $((kb / 1024)) MB 内存，用了 $((ticks * 1000 / $(getconf CLK_TCK))) 毫秒 CPU"
}

if [[ $kind == real* || $kind == whole* ]]; then
  # 三台真的常驻进程：打开帮忙连接，各自和它配对，那两台再互相配对
  here=$(dirname "$0")
  on() { local d=$1; shift; "$program" --home "$log/$d/home" --data-dir "$log/$d/data" "$@"; }
  begin() { stay "$1" "$program" --home "$log/$1/home" --data-dir "$log/$1/data" serve >"$log/$1.log" 2>&1 & }
  # 它没开始以前不能问：自己去开数据目录的话，它就开不了了
  began() { for _ in $(seq 200); do grep -q 已启动 "$log/$1.log" && break; sleep 0.1; done; }
  for d in vps phone computer; do
    mkdir -p "$log/$d/home"
    begin $d
    [ $d = vps ] && vps=$!
  done
  for d in vps phone computer; do
    began $d
    on $d devices name $d >/dev/null || { cat "$log/$d.log"; exit 1; }
  done
  seen() { echo "$1"; [[ $1 == *$2* ]] || { echo "没有看到：$2"; tail "$log"/*.log; exit 1; }; }
  # 问到有为止：哪一台 看到什么 问什么
  until_seen() {
    local d=$1 want=$2 said
    shift 2
    for _ in $(seq 80); do said=$(on "$d" "$@" 2>&1); [[ $said =~ $want ]] && break; sleep 0.5; done
    echo "-- $d: $*"
    echo "$said"
    [[ $said =~ $want ]] || { echo "没有看到：$want"; tail "$log"/*.log; exit 1; }
  }
  seen "$(on vps relay on --address 10.0.0.5 2>&1)" 不是公网地址
  up='"relayed": ?false'
  if [ "$kind" = realhome ]; then
    seen "$(on vps relay on --address 44.0.113.22 2>&1)" 还没有从外面试过
    python3 -I "$here/pair.py" "$log/computer" "$log/vps" computer || exit 1
    # 在家里的这一台经局域网地址用中转；它试不出外面连不连得到
    until_seen vps '连着 1 台' relay status
    until_seen vps '同一个局域网里' relay on --address 44.0.113.22
    python3 -I "$here/pair.py" "$log/phone" "$log/vps" phone || exit 1
    until_seen vps '连着 2 台' relay status
    until_seen vps '“phone”从外面连得到 TCP 7443' relay on --address 44.0.113.22
    python3 -I "$here/pair.py" "$log/phone" "$log/computer" phone || exit 1
    until_seen phone '"is": ?"up".*"is": ?"up"' --json devices
    until_seen computer '"is": ?"up".*"is": ?"up"' --json devices
    exit 0
  fi
  seen "$(on vps relay on --address 44.0.113.10 2>&1)" 还没有从外面试过
  python3 -I "$here/pair.py" "$log/phone" "$log/vps" phone || exit 1
  python3 -I "$here/pair.py" "$log/computer" "$log/vps" computer || exit 1
  until_seen vps '连着 2 台' relay status
  other=$(python3 -I "$here/pair.py" "$log/phone" "$log/computer" phone) || exit 1
  if [[ $kind == whole* ]]; then
    # 配对以后的全走一遍：打开、批准、移除
    mkdir "$log/computer/home/proj"
    {
      echo '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}'
      echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"cmd_run","arguments":{"command":"true"}}}'
      sleep 60
    } | on computer mcp "$log/computer/home/proj" >"$log/agent" 2>&1 &
    url=$(on phone ui --no-open | grep -o 'http://[^ ]*')
    relayed=false
    [ "$kind" = wholehard ] && relayed=true
    at phone python3 -I "$here/whole.py" "$url" "$other" $relayed \
      "$program" --home "$log/computer/home" --data-dir "$log/computer/data" devices remove phone || { tail "$log"/*.log "$log/agent"; exit 1; }
    # 账本里写着是哪一台批准的
    run=$(on computer --json timeline | sed -n 's/.*"run_id": \([0-9]*\).*/\1/p' | head -n 1)
    on computer --json run "$run" | grep -A5 '"answered_on": {' | grep '"name": "phone"' || { on computer --json run "$run"; exit 1; }
    for _ in $(seq 100); do grep -q '"id":1' "$log/agent" && break; sleep 0.1; done
    grep '"id":1' "$log/agent" || { echo "批准了却没有答复"; cat "$log/agent"; exit 1; }
    until_seen phone '"is": ?"(down|refused)"' --json devices
    exit 0
  fi
  if [ "$kind" = realtcp ]; then
    # 忘了放行 UDP：配对也经中转，之后一直中转
    until_seen phone '"relayed": ?true.*"relayed": ?true' --json devices
    until_seen vps '连得到 TCP 7443.*不确定 UDP' relay on --address 44.0.113.10
    exit 0
  fi
  if [ "$kind" = realhard ]; then
    # 打不了洞，一直中转；帮忙的那台重新启动以后，两台自己又连上
    through='"relayed": ?true'
    until_seen phone "$through" --json devices
    until_seen vps '今天 [1-9]' relay status
    echo '-- 重新启动帮忙的那台'
    kill $vps; wait $vps 2>/dev/null
    until_seen phone '"is": ?"down"' --json devices
    begin vps; began vps
    until_seen vps '连着 2 台' relay status
    until_seen phone "$through" --json devices
    # 移除的马上断开
    on vps devices remove phone
    until_seen vps '连着 1 台' relay status
    until_seen phone '"is": ?"(down|refused)".*"is": ?"(down|refused)"' --json devices
    exit 0
  fi
  until_seen phone "$up.*$up" --json devices
  until_seen vps '连得到 TCP 7443.*连得到 UDP 7443' relay on --address 44.0.113.10
  until_seen phone "$up.*$up" --json devices
  on vps relay off
  sleep 5
  until_seen phone "$up" --json devices
  exit 0
fi

stay computer "$program" __try-link wait "${wait[@]}" >"$log/wait" 2>&1 &
there=
for _ in $(seq 200); do
  there=$(sed -n "s/^wishledger __try-link to '\(.*\)'\$/\1/p" "$log/wait")
  [ -n "$there" ] && break
  sleep 0.1
done
[ -n "$there" ] || { echo "等的那一头没有准备好"; cat "$log/wait"; exit 1; }

to() { at phone "$program" __try-link to "$there" "${to[@]}" "$@" 2>&1 | tee "$log/to"; }
says() { grep -q "$1" "$log/to" || { echo "没有看到：$1"; [ -e "$log/relay" ] && cat "$log/relay"; exit 1; }; }
never() { ! grep -q "$1" "$log/to" || { echo "不该看到：$1"; exit 1; }; }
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
  relayed)
    # 两边都是普通的路由器：只知道中转在哪，先经它见面，很快就直连
    to --seconds 10 --megabytes 16
    grep -q '连着 2 台，转了 [1-9]' "$log/relay" || { echo "没有经过中转"; exit 1; }
    says '直连 44.0.113.22:'
    never '断了'
    ;;
  hard)
    # 有一边每次换端口：一直经中转
    sleep 2
    used 空着时
    to --seconds 8 --megabytes 100
    says '经中转'
    says '收 .* MB'
    never '直连'
    used '每个方向转 100 MB 以后'
    ;;
  tcponly)
    # 防火墙没有放行 UDP：问不到公网地址，也能中转
    to --seconds 8 --megabytes 8
    says '经中转'
    says '收 .* MB'
    ;;
  gone)
    # 直连以后关掉帮忙连接的那台，不受影响
    { sleep 7; echo '-- 关掉中转'; kill "$relay"; } &
    to --seconds 25 --megabytes 16
    says '直连 44.0.113.22:'
    says '收 .* MB'
    never '断了'
    if [ -e "/proc/$server" ]; then echo "中转还在"; exit 1; fi
    ;;
  stranger)
    to --seconds 1 --megabytes 0
    says '没有做：连不上'
    never '经中转'
    ;;
  removed)
    # 从名单里拿掉，正在用的 3 秒内断；放回去又能用
    {
      sleep 5; echo '-- 拿掉'; cat "$log/computer.pub" >"$log/allow"
      for _ in $(seq 30); do
        sed -n '/^名单里有 1 台/,$p' "$log/relay" | grep -q '^连着 1 台' && { : >"$log/cut"; break; }
        sleep 0.1
      done
      sleep 8; echo '-- 放回'; cat "$log/phone.pub" >>"$log/allow"
    } &
    to --seconds 45 --megabytes 0
    grep -A1 名单里有 "$log/relay"
    [ -e "$log/cut" ] || { echo "拿掉以后没有马上断"; cat "$log/relay"; exit 1; }
    says '经中转'
    # 断着时问的那一次有时一直等到放回去才答，就没有“断了”可说：答成了的里面有一次等过了断着的那 8 秒，也算又能用
    slowest=$(sed -n 's/.*最慢 \([0-9]*\).*/\1/p' "$log/to")
    [ "${slowest:-0}" -ge 8000 ] || says '又连上了'
    ;;
  flood)
    command -v python3 >/dev/null || { echo "跳过：没有 python3"; exit 0; }
    machine crowd
    plug crowd eth0 internet 44.0.113.66
    from=(44.0.113.66)
    for i in $(seq 100 199); do at crowd ip addr add 44.0.113.$i/24 dev eth0; from+=(44.0.113.$i); done
    to --seconds 2 --megabytes 0
    says '经中转'
    used 猛连以前
    at crowd python3 "$(dirname "$0")/flood.py" 44.0.113.10 7443 25 "${from[@]}" &
    sleep 6
    # 猛连的时候重新连一次
    to --seconds 10 --megabytes 8
    says '经中转'
    says '收 .* MB'
    never '没有做'
    used 猛连的时候
    wait %% 2>/dev/null
    [ -e "/proc/$server" ] || { echo "中转崩了"; cat "$log/relay"; exit 1; }
    ;;
esac
