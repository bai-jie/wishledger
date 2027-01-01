# 试设备互联的网络

为什么这样分层、试过的结果，见 [docs/design/devices.md](../../docs/design/devices.md)。

| 想看什么 | 怎么跑 |
|---|---|
| 安全层、一问一答、网络进程崩了或说胡话、关起来以后还能做什么 | `cargo test -p wishledger-core --lib link::` |
| 真的 iroh，两头在本机：连通、同时收发、崩溃后恢复、经过的字节里没有原文 | `cargo test -p wishledger --test link` |
| 模拟的几种网络 | `tests/link/run.sh target/debug/wishledger`，一两分钟；后面写名字就只跑那几种 |
| 来回要 0.2 秒时，打开另一台的首页要多久 | `tests/link/open.sh target/debug/wishledger`，约 10 秒；第二个参数是那一台的程序，可以给另一个版本 |
| 端口转发：真的服务、传 100 MB、收回 | `cargo test -p wishledger --test ports` |
| 端口转发：慢多少、每秒多少、断网 3 秒和 12 秒、断网时收回、别的用户连不上 | `tests/link/ports.sh target/debug/wishledger`，约一分钟；第二个参数是线上来回多少毫秒 |
| 在手机上打开另一台，和不怀好意的页面 | [phone.md](phone.md)，在模拟器里手动走 |
| 安全层多花多少 | `wishledger __try-link cost`，要用发布版 |
| 两台真的机器 | 下面 |

**升级 iroh 以后，上面几样都要重跑**，再加 arm64（`tests/arm64/`，用法见 [docs/design/android.md](../../docs/design/android.md)）和安卓模拟器里的一次：它在关起来的进程里跑，新版本可能多要一样我们没有放行的，编译时看不出来。

不怀好意的那台：`wishledger __try-link pretend 配对码 文件夹`，像平常的设备那样配对，之后不管问什么都照文件夹里的文件答；界面测试的“设备”那一份用它。`pair.py` 让两个正在运行的常驻进程配对，`open.sh` 用它。

## 模拟的几种网络

每种两头各跑一个真的 `wishledger __try-link`，中间是假的交换机和路由器：

- `same`：同一个 Wi-Fi，应当直连。
- `cut`：断网 12 秒再恢复，应当自己又连上。
- `moved`：一边换了地址。
- `apart`：各在一个家用路由器后面，没有帮忙连接的设备，应当说连不上。

下面几种另有一台公网主机帮忙连接（`__try-link relay`），前面有只放行一个端口的防火墙，两头只知道它在哪里：

- `relayed`：两边都是普通路由器，经它见面，很快变成直连。
- `hard`：一边的路由器每连一处换一个端口，打不了洞，一直经中转；顺便看中转占多少内存、转 100 MB 用多少 CPU（要用发布版才准）。
- `tcponly`：防火墙忘了放行 UDP，也能中转。
- `gone`：直连以后关掉中转，不受影响。
- `stranger`：不在名单里，用不了它。
- `removed`：从名单里拿掉马上断，放回去又能用。
- `flood`：100 个地址一起猛连（`flood.py`：不说话的、说一半的、说胡话的、连上就走的，加上 UDP），认得的照样能重新连上。

- `real`：三台真的常驻进程，走一遍用户的做法：公网上的那台 `relay on`，另外两台各自和它配对，再互相配对。`realhard` 同样，但打不了洞：一直中转，帮忙的那台重新启动后自己又连上，移除的马上断开。`realtcp`：只放行了 TCP，凭配对码经中转配对。
- `realhome`：帮忙的那台在家里，路由器只转发外面来的，从家里连自己的公网地址没有回音；家里另一台经局域网地址用它，和外面的一台互相连上。
- `whole`：接着走完剩下的：打开另一台的页面，在那里批准它的一个请求，那一台移除这一台后马上进不去。`wholehard` 同样，但一直中转。

要 Linux、`iproute2`、`iptables`，还要允许普通用户建 namespace。缺了哪样，或没有权限（如有的 CI），就说明原因、跳过，不算失败。

## 两台真的机器

一台运行 `wishledger __try-link wait`，把打印出来的整行命令拿到另一台上运行。它会说直连还是中转、来回多久、断了多久又连上、每秒传多少。开着的时候可以换网络、关 Wi-Fi 试。每次用新的钥匙，不碰数据目录；等着的那一头谁连来都答，但只会送回、收下或给出没有意义的字节，试完就关掉。

- 要经中转：在公网上的那台运行 `wishledger __try-link relay <公网 IP> --allow 名单文件`，把它打印的 `--relay …` 加到两头。两头的网络公钥要在名单文件里，用 `__try-link key 文件` 造，再加 `--key 文件`。`wait` 加 `--hide` 就不给自己的地址，对方只能先经中转。
- 安卓手机：把安装包里的 `lib/arm64-v8a/libwishledger.so` 用 `adb push` 放到 `/data/local/tmp/`，在 `adb shell` 里运行。这时用的是 `shell` 的身份，不受“本地网络”权限管；app 里的身份要另外试。
