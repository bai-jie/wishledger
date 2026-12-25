#!/bin/sh
# 在 NixOS 或装了 nix 的系统上试一遍打包好的程序。用法：smoke.sh <wishledger> <样例应用目录>
# 全部在临时目录里；命令沙箱要能用非特权 namespace，不能用 root 运行。
set -eu
wl=$1
apps=$2
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
export WISHLEDGER_HOME="$t/home" WISHLEDGER_DATA_DIR="$t/data"
mkdir -p "$t/home/Downloads" "$t/home/proj" "$t/home/.ssh"
echo SECRET > "$t/home/.ssh/id_test"

echo "== 应用的沙箱和类型检查"
"$wl" install "$apps/tidy-downloads" < /dev/null

echo "== 命令沙箱"
cat > "$t/home/proj/try.sh" <<'EOF'
echo made-in-sandbox > made.txt
uname -s
cat "$HOME/.ssh/id_test" 2>/dev/null && echo LEAK-home
ls /nix/var 2>/dev/null && echo LEAK-nix-daemon
if touch /nix/store/x 2>/dev/null; then echo LEAK-store; fi
echo finished
EOF
{
  echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}'
  echo '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"cmd_run","arguments":{"command":"sh try.sh"}}}'
  # 等回复；会话在标准输入关闭时结束，太早关会中止命令
  for _ in $(seq 60); do
    if grep -q '"id":2' "$t/out" 2>/dev/null; then break; fi
    sleep 1
  done
} | "$wl" mcp --allow-commands "$t/home/proj" > "$t/out"
cat "$t/out"
grep -q Linux "$t/out"
grep -q finished "$t/out"
if grep -qE 'LEAK|SECRET' "$t/out"; then
  echo "沙箱里看到了不该看到的"
  exit 1
fi
[ "$(cat "$t/home/proj/made.txt")" = made-in-sandbox ]
"$wl" timeline
echo "== 全部通过"
