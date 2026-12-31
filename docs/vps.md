# 让设备在外面也能互相连接

两台设备在同一个 Wi-Fi 下，直接配对就能用。不在一起时，要一台有公网地址、一直开着的机器帮它们找到对方，一般是租一台 VPS（云主机）。内容都加密，它看不到。为什么这样做见 [devices.md](devices.md)。

要准备：一台 Linux VPS（x64，Ubuntu 22.04、Debian 12 或更新的，512 MB 内存够用），知道它的公网 IP。会变的话，最好有一个指向它的域名。

## 1. 在 VPS 上装 wishledger

用你平常登录的用户，不要用 root。到 [Releases](../../../releases) 找最新试用版里 Linux 的 `.tar.gz`，复制下载地址：

```sh
curl -fL -o wishledger.tar.gz '下载地址'
mkdir -p ~/.local
tar -xzf wishledger.tar.gz -C ~/.local --strip-components=1
export PATH="$HOME/.local/bin:$PATH"      # 以后每次登录都要：写进 ~/.profile
wishledger --version
```

只用到 `wishledger` 这一个程序，不用装桌面版要的东西。别的设备也要用这一版或更新的。

## 2. 让它一直开着

```sh
wishledger autostart on            # 由 systemd 启动，断了会重新启动
sudo loginctl enable-linger "$USER"   # 退出登录、重新开机以后也接着运行
systemctl --user status wishledger   # 写着 active (running) 就好
```

## 3. 放行端口

在云服务商的网页上（“安全组”“防火墙规则”），给这台机器加两条入站规则，来源都是 `0.0.0.0/0`：

| 协议 | 端口 |
|---|---|
| TCP | 7443 |
| UDP | 7443 |

机器自己有防火墙的也要放行，例如 `sudo ufw allow 7443`。漏了 UDP 也能配对、能用，但两台不能直连，都经它中转，慢一些。

## 4. 打开帮忙连接

```sh
wishledger devices name 机房        # 起个名字，别的设备配对时看到它
wishledger relay on --address 公网IP或域名
```

`--address` 写从外面看到的地址，在云服务商的网页上查；`ip addr` 里常常只有内网地址，写了会被拒绝。7443 被占用时加 `--port`，防火墙也照着改。

## 5. 每台设备各和它配对一次

在 VPS 上，每加一台运行一次：

```sh
wishledger devices pair
```

配对码会变，用最新显示的那一串。

- 电脑：把它复制到“我的 → 我的设备 → 加一台”里粘贴。命令行是 `wishledger devices join`。
- 两边显示同样的 4 位数字，才在 VPS 的终端里同意，选“我的设备”。让不让那台操作 VPS 上的 wishledger 随你，不影响连接。

然后在要互相操作的两台之间也配对一次，在哪里都行，不用在同一个 Wi-Fi 下。

## 6. 看好了没有

```sh
wishledger relay on --address 公网IP或域名     # 再运行一次：请已经配对的那台从外面试连
wishledger relay status                        # 现在连着谁、中转了多少
```

让一台电脑用手机的热点，再打开“我的设备”：另一台写着“在线，直连”或“在线，经中转”就是通了。

## 连不上时

| 看到什么 | 多半是 |
|---|---|
| “从外面连不到 TCP 7443” | 云服务商的防火墙没有放行，或加到了别的机器上 |
| 一直是“经中转” | UDP 没有放行；或有一边的路由器打不了洞（公司网络、有的手机网络），这时就是这样用 |
| 配对时“找不到那台设备” | 端口没有放行；配对码过了 5 分钟；或 `--address` 写错了 |
| VPS 换了 IP | 用域名的：改好域名，再运行一次 `relay on`，各台重新打开 wishledger。用 IP 的：用新的 IP 运行 `relay on`，每台重新配对一次 |
| 不知道 VPS 上怎么了 | `wishledger relay status`，`journalctl --user -u wishledger` |

不用了：`wishledger relay off`，再把防火墙规则删掉。
