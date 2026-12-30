#!/usr/bin/env python3
"""比较两个版本许愿做出来的界面好不好看：同样几句愿望各做一遍，操作几下，截图并排放。
会调用真实的模型，要花钱（每句每边一到几次）。用在改了许愿的提示词、部件之后。

用法：python3 tests/ui/looks.py 设好模型的数据目录 旧的程序 新的程序 输出目录 [愿望.txt 或上次的 result.json]
- 数据目录用 `wishledger --data-dir 目录 models …` 设好，两个程序都要打得开；它里面有密钥，只复制到临时目录，用完删掉。
- 愿望一行一句，不写就用下面的 WISHES。给 result.json 就不再许愿，把上次做出来的装上重新截图，不花钱（只改了样子时用）。
- 输出目录要是空的或不存在。结果是里面的 looks.png（每行一句，旧的在左）、各张截图和 result.json（各写了几次、问题、花了多少和做出来的应用）。
- 做出来的是空的应用，所以先放进它自己的例子里保存着的数据（日期挪到今天前后），再把例子的操作做一遍，然后截图。
看的时候：最想知道的是不是一眼看到；是不是按内容选的部件，还是都成了表格和表单；几个应用是不是各有各的样子。
浏览器和镜像的要求与 run.py 相同。
"""

import datetime, json, os, pathlib, re, shutil, sqlite3, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

HERE = pathlib.Path(__file__).resolve().parent
BROWSER = os.environ.get("UI_BROWSER") or "chromium"
IMAGE = os.environ.get("UI_IMAGE") or ("filestore-ui-check:latest" if BROWSER == "chromium" else "wishledger-ui-browsers:latest")
WISHES = [
    "家里每盆花隔几天浇一次不一样，帮我记着，今天该浇哪几盆一眼看到",
    "记宝宝喂奶、睡觉和换尿布的时间",
    "冰箱里的东西什么时候过期，快到期的让我先看到",
    "记录每次跑步的距离和用时，算出配速，看有没有进步",
    "几个朋友一起旅行，记谁付了多少钱，最后算谁该给谁多少",
    "自己加单词和意思来背，像翻卡片一样，记不住的多出现几次",
    "写日记，每天几句话加上心情，能翻以前的",
    "记猫的体重、驱虫和疫苗，下次该什么时候做",
    "我的一周课程表，打开就看到今天有什么课",
    "把我订阅的各种会员记下来，每个月一共花多少，接下来哪个要扣费",
]


def shifted(example):
    """把例子里的日期和毫秒数整天地挪到今天，不然看到的是几个月前的数据。"""
    text = json.dumps(example, ensure_ascii=False)
    found = re.match(r"\d{4}-\d\d-\d\d", example.get("now") or "")
    if not found:
        return example
    days = (datetime.date.today() - datetime.date.fromisoformat(found[0])).days

    def move(m):
        try:
            return (datetime.date.fromisoformat(m[0]) + datetime.timedelta(days)).isoformat()
        except ValueError:
            return m[0]
    text = re.sub(r"(?<!\d)\d{4}-\d\d-\d\d(?!\d)", move, text)
    text = re.sub(r"(?<!\d)1[6-9]\d{11}(?!\d)", lambda m: str(int(m[0]) + days * 86_400_000), text)
    return json.loads(text)


class Side:
    """一个程序，用自己的一份数据。"""

    def __init__(self, name, program, setup, temp):
        self.name, self.program = name, pathlib.Path(program).resolve()
        self.home, self.data = temp / name / "home", temp / name / "data"
        self.home.mkdir(parents=True)
        shutil.copytree(setup, self.data, ignore=shutil.ignore_patterns("socket", "*.lock"))
        self.server = None

    def run(self, *args, timeout=1800):
        return subprocess.run([str(self.program), "--home", str(self.home), "--data-dir", str(self.data), *args],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)

    def ask(self, *args):
        r = self.run("--json", *args)
        if r.returncode != 0:
            raise RuntimeError(r.stderr.strip() or r.stdout.strip())
        return json.loads(r.stdout)["data"]

    def serve(self):
        self.server = subprocess.Popen([str(self.program), "--home", str(self.home), "--data-dir", str(self.data), "serve"],
                                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            if (self.data / "socket").exists() and self.run("apps").returncode == 0:
                return
            time.sleep(0.1)
        raise RuntimeError(f"{self.name}：常驻进程没有启动")

    def make(self, wishes):
        """一句一句做；做不出来的也留着，它也是结果。"""
        made = []
        for text in wishes:
            before = {w["id"] for w in self.ask("wishes")}
            r = self.run("wish", text, "--agree")
            new = [w for w in self.ask("wishes") if w["id"] not in before]
            w = max(new, key=lambda w: w["id"]) if new else {}
            app = (w.get("result") or {}).get("app")
            package = self.ask("source", app) if app else None
            steps = self.prepare(app, package) if app else []
            made.append({"wish": text, "app": app, "calls": len(w.get("calls", [])), "costs": w.get("costs", []),
                         "problems": [c.get("problems", []) for c in w.get("calls", [])],
                         "error": None if app else (w.get("error") or r.stderr.strip())[-500:], "steps": steps, "package": package})
            print(f"{self.name}：{text} → {app or '没做出来'}", flush=True)
        return made

    def remake(self, made):
        """把上次做出来的装上。"""
        for i, m in enumerate(made):
            if not m["app"]:
                continue
            d = self.home / f"app-{i}"
            d.mkdir()
            (d / "manifest.json").write_text(json.dumps(m["package"]["manifest"], ensure_ascii=False))
            (d / "examples.json").write_text(json.dumps(m["package"].get("examples", []), ensure_ascii=False))
            for name, text in m["package"]["sources"].items():
                (d / f"{name}.ts").write_text(text)
            r = self.run("install", str(d))
            if r.returncode != 0:
                raise RuntimeError(f"{m['app']}：{r.stderr}")
            m["steps"] = self.prepare(m["app"], m["package"])
        return made

    def prepare(self, app, package):
        """放进例子里保存着的数据，返回要做的操作。"""
        examples = sorted((shifted(e) for e in package.get("examples", [])), key=lambda e: -len(e.get("data", {})))
        if examples:
            self.fill(app, examples[0].get("data", {}))
        return [s for e in examples for s in e.get("steps", []) if s.get("act")]

    def fill(self, app, data):
        with sqlite3.connect(self.data / "ledger.db", timeout=30) as db:
            db.executemany("INSERT OR REPLACE INTO app_data(app, key, value, time) VALUES (?, ?, ?, ?)",
                           [(app, k, json.dumps(v, ensure_ascii=False), int(time.time() * 1000)) for k, v in data.items()])

    def url(self):
        r = self.run("ui", "--no-open")
        if r.returncode != 0:
            raise RuntimeError(r.stderr)
        return r.stdout.strip()

    def stop(self):
        if self.server and self.server.poll() is None:
            self.server.terminate()
            try:
                self.server.wait(20)
            except subprocess.TimeoutExpired:
                self.server.kill()


def main():
    if len(sys.argv) not in (5, 6):
        sys.exit(__doc__)
    setup, old, new, out = sys.argv[1:5]
    out = pathlib.Path(out).resolve()
    if out.exists() and any(out.iterdir()):
        sys.exit(f"{out} 不是空的")
    out.mkdir(parents=True, exist_ok=True)
    wishes, again = WISHES, None
    if len(sys.argv) == 6 and sys.argv[5].endswith(".json"):
        again = json.loads(pathlib.Path(sys.argv[5]).read_text())
    elif len(sys.argv) == 6:
        wishes = [x.strip() for x in pathlib.Path(sys.argv[5]).read_text().splitlines() if x.strip()]
    name = f"wishledger-looks-{os.getpid()}"
    # mkdtemp 只有自己能读
    temp = pathlib.Path(tempfile.mkdtemp(prefix="wishledger-looks-"))
    sides = []
    try:
        for side, program in [("old", old), ("new", new)]:
            sides.append(Side(side, program, setup, temp))
            sides[-1].serve()
        with ThreadPoolExecutor(2) as pool:
            made = list(pool.map(lambda s: s.remake(again[s.name]) if again else s.make(wishes), sides))
        job = [{"name": s.name, "url": s.url(), "made": m} for s, m in zip(sides, made)]
        (out / "result.json").write_text(json.dumps({s.name: m for s, m in zip(sides, made)}, ensure_ascii=False, indent=2))
        code = subprocess.run(
            ["docker", "run", "--rm", "-i", "--init", "--name", name, "--network", "host", "-u", f"{os.getuid()}:{os.getgid()}",
             "-e", "HOME=/tmp", "-e", "TZ=Asia/Shanghai", "-e", f"UI_BROWSER={BROWSER}", "-v", f"{HERE}:/ui:ro", "-v", f"{out}:/out", "-w", "/out",
             IMAGE, "node", "/ui/looks.mjs"], input=json.dumps(job), text=True).returncode
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)
        for s in sides:
            s.stop()
        shutil.rmtree(temp)
    for s, m in zip(sides, made):
        apps = [x for x in m if x["app"]]
        print(f"{s.name}：{len(m)} 句做出 {len(apps)} 个，一次写对 {sum(x['calls'] == 1 for x in apps)} 个，"
              f"花费 {sum(c['amount'] for x in m for c in x['costs']):.4f}")
    print(f"并排的图是 {out / 'looks.png'}")
    sys.exit(code)


main()
