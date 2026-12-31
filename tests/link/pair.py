"""让两个正在运行的常驻进程配对：pair.py <一台的目录> <另一台的目录> [给前一台起的名字]，目录里各有 home/ 和 data/。
后一台显示配对码、同意，给“能替它批准”。打印后一台的设备公钥。"""
import json, os, socket, sys, threading, time


def ask(at, **command):
    # 路径太长的连不上，所以从目录进去
    d = os.open(f"{at}/data", os.O_RDONLY)
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(f"/proc/self/fd/{d}/socket")
            s.sendall(json.dumps({"home": f"{at}/home", "ask": {"command": command}}).encode() + b"\n")
            answer = json.loads(s.makefile().readline())
    finally:
        os.close(d)
    if "ok" not in answer:
        sys.exit(f"没有配上：{answer}")
    return answer["ok"]["data"]


def known(at):
    return {d["key"] for d in ask(at, command="devices")["devices"]}


one, other, name = (*sys.argv[1:], "笔记本")[:3]
before = known(one)
code = ask(other, command="start_pairing")["code"]


def join():
    try:
        ask(one, command="join_device", code=code, mine=True)
    except SystemExit as e:  # 在另一个线程里，不打印就看不到
        print(e, file=sys.stderr)


joining = threading.Thread(target=join, daemon=True)
joining.start()
for _ in range(400):
    now = ask(other, command="pairing")
    if now["is"] == "asking":
        break
    time.sleep(0.1)
else:
    sys.exit(f"没有等到来配对的：{now['is']}")
ask(other, command="accept_pairing", device=now["guest"]["key"], name=name, mine=True, rights="approve")
joining.join()
print(*known(one) - before)
