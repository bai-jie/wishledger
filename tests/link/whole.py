"""配对以后走完剩下的：打开另一台的页面，在那里批准它的一个请求，那一台移除这一台后马上进不去。由 run.sh 的 whole、wholehard 在这一台上运行：
whole.py <这一台登录的网址> <另一台的设备公钥> <relayed 应当是 true 还是 false> <移除这一台的命令…>"""

import json, pathlib, subprocess, sys, time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from open import Page, wait_up

own, device, relayed = Page(sys.argv[1]), sys.argv[2], sys.argv[3] == "true"
start = time.monotonic()
while time.monotonic() - start < 90:
    state = wait_up(own, device)
    if state["relayed"] == relayed:
        break
    time.sleep(0.5)
else:
    sys.exit(f"不是要的那种连法：{state}")
print(f"{time.monotonic() - start:.1f} 秒后连上了：{state}")

there = Page(own.post("/api/there", {"open": device})["url"])
assert b"<html" in there.ask("GET", "/")[0], "不是它的页面"
guest = there.post("/api/status", {})["guest"]
print(f"打开了它的页面，它知道是谁在看：{guest}")

for _ in range(100):
    approvals = there.post("/api/command", {"command": "approvals"})["data"]
    if approvals:
        break
    time.sleep(0.1)
else:
    sys.exit("没有等到它的请求")
[p] = approvals
there.post("/api/command", {"command": "answer", "id": p["id"], "digest": p["digest"], "allow": True})
print("在它的页面里批准了一个请求")

subprocess.run(sys.argv[4:], check=True)
for _ in range(50):
    try:
        there.post("/api/command", {"command": "apps"})
    except (AssertionError, OSError) as e:
        print(f"移除以后进不去了：{str(e)[:200]}")
        break
    time.sleep(0.1)
else:
    sys.exit("移除以后还进得去")
