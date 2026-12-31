"""端口转发的量和断网，由 ports.sh 用：serve [端口] | measure <转发的地址> <转到第三台的地址> <直接连的地址> | hold <地址> <开好时建的文件> [cut]。

服务听 7000：第一个字节 e 是回声，g 后面八个字节是要多少就给多少，p 是收完了说一个字节。"""
import os, socket, struct, sys, threading, time

BLOCK = b"\x5a" * 65536


def serve(port="7000"):
    with socket.create_server(("0.0.0.0", int(port)), backlog=200) as l:
        while True:
            threading.Thread(target=answer, args=(l.accept()[0],), daemon=True).start()


def answer(s):
    with s:
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        kind = s.recv(1)
        if kind == b"e":
            while data := s.recv(65536):
                s.sendall(data)
        elif kind == b"g":
            left = struct.unpack("!Q", s.recv(8, socket.MSG_WAITALL))[0]
            while left:
                left -= s.send(BLOCK[: min(left, len(BLOCK))])
        elif kind == b"p":
            while s.recv(1 << 20):
                pass
            s.sendall(b"k")


def dial(at):
    host, port = at.rsplit(":", 1)
    s = socket.create_connection((host, int(port)), timeout=60)
    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return s


def trip(s):
    start = time.monotonic()
    s.sendall(b"x")
    assert s.recv(1) == b"x"
    return (time.monotonic() - start) * 1000


def middle(at):
    with dial(at) as s:
        s.sendall(b"e")
        all = sorted(trip(s) for _ in range(40))
        return all[len(all) // 2]


def cpu():
    """全部 wishledger 进程用掉的 CPU 秒数：核心、网络进程。"""
    out = {"核心": 0.0, "网络进程": 0.0}
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            args = open(f"/proc/{p}/cmdline").read().split("\0")
            stat = open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()
        except OSError:
            continue
        kind = "网络进程" if "__link" in args else "核心" if "serve" in args and "wishledger" in args[0] else None
        if kind:
            out[kind] += (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK")
    return out


def pull(at, size):
    with dial(at) as s:
        s.sendall(b"g" + struct.pack("!Q", size))
        got = 0
        while data := s.recv(1 << 20):
            got += len(data)
        assert got == size, f"收到 {got}，应当是 {size}"


def push(at, size):
    with dial(at) as s:
        s.sendall(b"p")
        for _ in range(size // len(BLOCK)):
            s.sendall(BLOCK)
        s.shutdown(socket.SHUT_WR)
        assert s.recv(1) == b"k"


def measure(forwarded, third, direct):
    a, b, c = middle(direct), middle(forwarded), middle(third)
    print(f"来回：直接 {a:.1f} 毫秒，转发 {b:.1f}，转到局域网里另一台 {c:.1f}")
    size = 1600 * len(BLOCK)
    for name, go in (("收", pull), ("发", push)):
        for kind, at in (("直接", direct), ("转发", forwarded)):
            before, start = cpu(), time.monotonic()
            go(at, size)
            took, after = time.monotonic() - start, cpu()
            used = "，".join(f"{k}一共用 CPU {after[k] - before[k]:.1f} 秒" for k in after)
            print(f"{name} {size / 1e6:.0f} MB，{kind}：每秒 {size / 1e6 / took:.0f} MB" + (f"（两台的{used}）" if kind == "转发" else ""))
    # 一条在传大的，别的来回慢多少
    big = threading.Thread(target=pull, args=(forwarded, size))
    big.start()
    time.sleep(0.3)
    print(f"旁边在传大的时候，来回 {middle(forwarded):.1f} 毫秒")
    big.join()
    with dial(forwarded) as first:
        first.sendall(b"e")
        many = [dial(forwarded) for _ in range(50)]
        for s in many:
            s.sendall(b"e")
        assert all(trip(s) < 5000 for s in many + [first])
        for s in many:
            s.close()
    print("51 条同时开着，都通")


def hold(at, ready, cut=None):
    with dial(at) as s:
        s.sendall(b"e")
        trip(s)
        open(ready, "w").close()
        s.settimeout(40)
        start = time.monotonic()
        # 一直说
        while time.monotonic() - start < 12:
            try:
                took = trip(s)
            except (OSError, AssertionError) as e:
                if cut:
                    return print(f"断开了，{time.monotonic() - start:.1f} 秒后")
                sys.exit(f"断了：{e!r}")
            if took > 2000:
                print(f"等了 {took / 1000:.1f} 秒，接上了")
            time.sleep(0.1)
        if cut:
            sys.exit("该断的还通着")


def one(at):
    """连一次，通了才算成功。"""
    with dial(at) as s:
        s.sendall(b"e")
        trip(s)
    print("连得上")


def again(at):
    """网刚好：像真的程序那样断了就重新连，直到通了。"""
    start = time.monotonic()
    while time.monotonic() - start < 30:
        try:
            with dial(at) as s:
                s.sendall(b"e")
                trip(s)
                return print(f"{time.monotonic() - start:.1f} 秒后重新连上了")
        except (OSError, AssertionError):
            time.sleep(0.2)
    sys.exit("网好了还连不上")


globals()[sys.argv[1]](*sys.argv[2:])
