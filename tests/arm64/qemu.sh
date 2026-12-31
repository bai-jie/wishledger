#!/usr/bin/env bash
# 没有 arm64 的机器时，用 qemu 模拟一台来跑 check.sh（seccomp、内存上限和指针标记都是真的）
# 用法：qemu.sh <arm64 的 Linux 内核> <arm64 的静态 busybox> <check.sh 的三个参数…>
# 安装包里的程序是动态链接的，要跑它就再给 SYSTEM=<目录>，里面是安卓的 bin/linker64 和 lib64/{libc,libm,libdl}.so，
# 可以从 AOSP 的 prebuilts/runtime 里 com.android.runtime-arm64.apex 取出来
# 模拟的机器慢，解大图片的几个测试会超过自己的时限，真的 arm64 上不会
set -euo pipefail
here=$(dirname "$(realpath "$0")")
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
mkdir -p "$d"/root/{bin,proc,sys,dev,tmp}
cp "$2" "$d/root/bin/busybox"
cp "$3" "$d/root/wishledger"
cp "$4" "$d/root/tests"
cp -r "$5" "$d/root/apps"
cp "$here/check.sh" "$d/root/"
[ -z "${SYSTEM:-}" ] || cp -r "$SYSTEM" "$d/root/system"
cat > "$d/root/init" <<'I'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc none /proc
mount -t sysfs none /sys
mount -t devtmpfs none /dev
mount -t tmpfs none /tmp
ip link set lo up
sh /check.sh /wishledger /tests /apps
echo "arm64 结果：$?"
poweroff -f
I
chmod -R u+w "$d/root"
chmod +x "$d/root/init"
(cd "$d/root" && find . | cpio -o -H newc --quiet) > "$d/initrd"
timeout "${TIMEOUT:-1500}" qemu-system-aarch64 -machine virt -cpu "${CPU:-cortex-a76}" -smp 4 -m 4G -nographic -no-reboot -net none \
  -kernel "$1" -initrd "$d/initrd" -append "console=ttyAMA0 quiet panic=-1" < /dev/null | tee "$d/log"
grep -q '^arm64 结果：0' "$d/log"
