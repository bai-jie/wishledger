"""像浏览器那样打开另一台的首页，打印每一步到第几秒。由 open.sh 在这一台上运行：open.py <登录的网址> <设备公钥>"""

import concurrent.futures, http.client, json, re, sys, time, urllib.parse

HTTP_AT_ONCE = 6  # 浏览器对一个网站同时开几个连接


class Page:
    def __init__(self, url):
        self.at = urllib.parse.urlsplit(url)
        self.origin = f"http://{self.at.netloc}"
        self.headers = {}
        r, headers = self.ask("POST", "/api/login", {"code": self.at.fragment.removeprefix("code=")})
        self.headers["X-Wishledger-Token"] = json.loads(r)["token"]
        if cookie := headers.get("Set-Cookie"):
            self.headers["Cookie"] = cookie.split(";")[0]

    def ask(self, method, path, body=None, headers={}):
        c = http.client.HTTPConnection("127.0.0.1", self.at.port, timeout=60)
        more = {"Origin": self.origin, "Content-Type": "application/json"} if body is not None else {}
        c.request(method, path, json.dumps(body) if body is not None else None, {"Host": self.at.netloc, **self.headers, **more, **headers})
        r = c.getresponse()
        text = r.read()
        assert r.status == 200, (path, r.status, text[:300])
        return text, r.headers

    def post(self, path, body):
        """还在做的，照页面那样过一会儿再来问。"""
        answer = json.loads(self.ask("POST", path, body)[0])
        while "running" in answer:
            time.sleep(0.5)
            answer = json.loads(self.ask("POST", "/api/job", {"job": answer["running"]})[0])
        assert "error" not in answer, (body, answer)
        return answer.get("ok", answer)

    def files(self, pool):
        """首页，和它一层层引用的，一层里的同时取。"""
        seen, size, next = {"/"}, 0, ["/"]
        while next:
            texts = list(pool.map(lambda p: self.ask("GET", p)[0], next))
            size += sum(map(len, texts))
            found = {p for t in texts for p in re.findall(rb'(?:from |import |src=|href=)"(/[^"]*)"', t)}
            next = [p for p in sorted(x.decode() for x in found) if p not in seen]
            seen.update(next)
        return len(seen), size


def wait_up(own, device):
    """等到连上那一台。返回直连还是中转。"""
    for n in range(1, 200):
        state = own.post("/api/there", {"look": device})["device"]["state"]
        if state["is"] == "up":
            return state
        time.sleep(0.05 * min(n, 40))
    sys.exit(f"连不上：{state}")


def main():
    own, device = Page(sys.argv[1]), sys.argv[2]
    start = time.monotonic()

    def step(what):
        print(f"{time.monotonic() - start:5.2f} 秒  {what}", flush=True)

    step(f"连上了，拿到了它的页面：{wait_up(own, device)}")
    url = own.post("/api/there", {"open": device})["url"]
    with concurrent.futures.ThreadPoolExecutor(HTTP_AT_ONCE) as pool:
        page = Page(url)
        n, size = page.files(pool)
        step(f"框里的 {n} 个文件，{size >> 10} KB")
        page.post("/api/status", {})
        step("登录，问到了状态")
        commands = [{"command": "apps"}, {"command": "problems"}, {"command": "wishes", "limit": 10},
                    {"command": "timeline", "app": None, "limit": 40, "attention_first": False}]
        list(pool.map(lambda c: page.post("/api/command", c), commands))
        step("首页的内容齐了")
        page.post("/api/command", {"command": "apps"})
        step("再点一下")
        page.files(pool)
        step("刷新，文件又取了一遍")


if __name__ == "__main__":
    main()
