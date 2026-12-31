"""python3 -m unittest discover -s packaging"""

import contextlib, hashlib, io, json, os, pathlib, re, subprocess, tempfile, unittest, zipfile
from unittest import mock

import dev_release as d
import icon
import licenses

SHA = "60f10086" + "0" * 56


def release(n, **other):
    sha = f"{n:07x}" + "0" * 57
    r = {"id": n, "tag_name": d.name_of(1_800_000_000 + n, sha), "prerelease": True, "draft": False, "target_commitish": sha, "author": {"login": d.BOT}}
    return {**r, **other}


class Icon(unittest.TestCase):
    def test_drawn_from_the_one_description(self):
        self.assertEqual(icon.stale(), [], "运行 python3 packaging/icon.py")


class Release(unittest.TestCase):
    def test_names_sort_by_time(self):
        self.assertEqual(d.name_of(1798528325, SHA), "dev-2026-12-29-071205-60f1008")
        times = [1798528325 + n * 7919 for n in range(500)]
        self.assertEqual(sorted(names := [d.name_of(t, SHA) for t in times]), names)

    def test_only_its_own_old_ones_are_removed(self):
        mine = [release(n) for n in range(14)]
        others = [
            release(100, tag_name="v1.0"), release(101, prerelease=False), release(102, author={"login": "wishledger"}),
            release(103, target_commitish="main"), release(104, target_commitish=SHA), release(105, tag_name="dev-2026-12-29"),
        ]
        gone = d.to_remove([*others, *reversed(mine), release(20, draft=True)], mine[13]["tag_name"])
        self.assertEqual([r["id"] for r in gone], [3, 2, 1, 0, 20])
        self.assertEqual(d.to_remove(mine[:10], mine[9]["tag_name"]), [])
        self.assertEqual(d.newest([*others, *mine, release(20, draft=True)])["id"], 13)
        self.assertIsNone(d.newest(others))

    def test_when_to_release(self):
        last = release(1)
        self.assertIsNone(d.why_not(True, "x", None, False, []))
        self.assertIsNone(d.why_not(True, "x", last, True, ["docs/a.md", "crates/a.rs"]))
        for why, args in {
            "不在 main": (False, "x", None, False, []),
            "已经发过了": (True, last["tag_name"], last, True, []),
            "更新的": (True, "x", last, False, []),
            "只改了文档": (True, "x", last, True, ["docs/a.txt", "README.md"]),
        }.items():
            self.assertIn(why, d.why_not(*args))

    def test_notes_say_what_is_missing(self):
        n = "wishledger-0.1.0-dev-2026-12-29-071205-60f1008"
        text = d.notes("dev-x", SHA, [f"{n}_amd64.deb", f"{n}-linux-amd64.tar.gz", f"{n}-android-arm64-test-signed.apk"], ["谢谢 @someone"])
        self.assertIn(d.MAC_LATER, text)
        self.assertIn("**这次没有**：安卓（x86_64）", text)
        self.assertIn("换版本要先卸载", text)
        self.assertNotIn("@someone", text)
        text = d.notes("dev-x", SHA, [f"{n}-android-universal.apk", f"{n}-android-arm64.apk", f"{n}-android-x86_64.apk", f"{n}-macos-arm64.zip"], [])
        for kind in ["android-arm64.apk", "android-x86_64.apk", "android-universal.apk", "macos-arm64.zip"]:
            self.assertEqual(text.count(f"`{n}-{kind}`"), 1, kind)
        self.assertIn("**这次没有**：Linux", text)
        self.assertNotIn(d.MAC_LATER, text)
        self.assertIn("仍要打开", text)
        self.assertNotIn("换版本要先卸载", text)


class Names(unittest.TestCase):
    """打包时起的文件名，和程序里检查更新、下载时拼的（crates/core/src/version.rs 的 KINDS）是同一套。"""

    ROOT = pathlib.Path(__file__).parent.parent

    def shell(self, path, find, /, **values):
        """文件里正好有一处 `find`（正则，括号里是文件名），换掉里面的变量。"""
        found = re.findall(find, (self.ROOT / path).read_text())
        self.assertEqual(len(found), 1, f"{path} 里 {find}")
        name = re.sub(r"\$\{?(\w+)\}?", lambda m: values["arg" + m[1] if m[1].isdigit() else m[1]], found[0])
        self.assertNotIn("$", name)
        return name

    def test_same_as_in_the_program(self):
        text = (self.ROOT / "crates/core/src/version.rs").read_text()
        kinds = re.findall(r'^    kind\("([\w-]+)", \("(\w+)", "(\w+)"\), "([^"]+)", "([^"]+)"\),$', text, re.M)
        self.assertEqual(len(kinds), text.count("\n    kind("))
        number, build = "0.1.0", d.name_of(1798528325, SHA)
        ours = {(k, os, arch): f"{before}{number}-{build}{after}" for k, os, arch, before, after in kinds}

        linux = "crates/desktop/packaging/linux.sh"
        file = self.shell(linux, r"file=(\S+)", number=number, build=build)
        tar = self.shell(linux, r"\nname=(\S+)", file=file, arch="amd64")
        env = {"WISHLEDGER_VERSION": number, "WISHLEDGER_BUILD": build}
        made = {
            ("deb", "linux", "x86_64"): self.shell(linux, r'"\$out/([^"]+\.deb)"', file=file, arch="amd64"),
            ("tar", "linux", "x86_64"): self.shell(linux, r'"\$out/([^"]+\.tar\.gz)"', name=tar),
            ("mac", "macos", "aarch64"): self.shell(".github/actions/package-macos/action.yml", r'"dist/(\S+\.zip)"', **env),
        }
        package = ".github/workflows/package.yml"
        names = dict(re.findall(r"^          package (\w+) \$(arm|x86)$", (self.ROOT / package).read_text(), re.M))
        self.assertEqual(names, {"arm64": "arm", "x86_64": "x86"})
        # 换上固定的签名以后，只去掉 -test-signed
        self.assertIn("new=${old%-test-signed.apk}.apk", (self.ROOT / ".github/workflows/release.yml").read_text())
        for name, arch in [("arm64", "aarch64"), ("x86_64", "x86_64")]:
            apk = self.shell(package, r'"dist/(\S+\.apk)"', arg1=name, **env)
            made["apk-test", "android", arch] = apk
            made["apk", "android", arch] = apk.removesuffix(d.TEST_SIGNED) + ".apk"
        self.assertEqual(ours, made)


class GitHub:
    """假的 gh 和 git，只认用到的几句；别的一律报错。"""

    def __init__(self, releases, on_main=True, mac="success"):
        self.releases, self.on_main = releases, on_main
        # 正在看的那次运行里有哪些任务；没有另说的是 Mac 的
        self.jobs, self.files, self.artifacts, self.runs = {"macos-arm64": mac}, ["a.rs"], [], {}
        self.tags = {r["tag_name"]: r["target_commitish"] for r in releases}
        self.did, self.breaks = [], None

    def run(self, *c):
        match c:
            case ["git", "rev-parse", sha]:
                return sha + "\n"
            case ["git", "log", "-1", _, sha]:
                return f"{1_800_000_000 + int(sha[:7], 16)} {sha}"
            case ["git", "log", *_]:
                return "改动\n"
            case ["git", "diff", *_]:
                return "\n".join(self.files) + "\n"
            case ["gh", "api", "--paginate", path, *_]:
                if "/actions/artifacts" in path:
                    if self.breaks == "列出":
                        raise subprocess.CalledProcessError(1, c)
                    # 名字由 GitHub 筛
                    wanted = path.split("name=")[1]
                    listed = [{k: v for k, v in a.items() if k != "zip"} for a in self.artifacts if a["name"] == wanted]
                elif "/jobs" in path:
                    listed = [{"name": n, "conclusion": c} for n, c in self.jobs.items()]
                else:
                    listed = self.releases
                return "\n".join(map(json.dumps, listed))
            case ["gh", "api", path] if "/actions/runs/" in path:
                return json.dumps(self.runs[int(path.split("/")[-1])])
            case ["gh", "api", "-X", "DELETE", path]:
                self.did.append(f"删 {path.removeprefix('repos/o/r/')}")
                self.releases = [r for r in self.releases if not path.endswith(f"/releases/{r['id']}")]
                for r in self.releases:
                    r["assets"] = [a for a in r["assets"] if not path.endswith(f"/assets/{a['id']}")]
                return ""
            case ["gh", "api", path] if "/git/ref/tags/" in path:
                return json.dumps({"object": {"sha": self.tags[path.split("/")[-1]]}})
            case ["gh", "api", path]:
                return json.dumps(next(r for r in self.releases if path == f"repos/o/r/releases/{r['id']}"))
            case ["gh", "release", "upload", tag, file]:
                r, file = next(r for r in self.releases if r["tag_name"] == tag), pathlib.Path(file)
                assert all(a["name"] != file.name for a in r["assets"]), "同名的还在"
                self.did.append(f"传 {file.name}")
                r["assets"].append(asset(file.name, file.read_bytes(), id=900 + len(self.did)))
                if self.breaks == "上传":
                    r["assets"][-1]["state"] = "starter"
                    raise subprocess.CalledProcessError(1, c)
                if self.breaks == "内容":
                    r["assets"][-1]["digest"] = "sha256:0"
                return ""
        raise AssertionError(c)

    def subprocess_run(self, c, input=None, stdout=None, **_):
        if c[:3] == ["gh", "release", "create"]:
            tag, commit, files = c[3], c[c.index("--target") + 1], [pathlib.Path(f) for f in c[c.index("-") + 1:]]
            assert tag not in self.tags, "发重了"
            self.tags[tag] = commit
            n = int(commit[:7], 16)
            self.releases.append({**release(n), "body": input, "assets": [asset(f.name, f.read_bytes(), id=n * 100 + i) for i, f in enumerate(files)]})
            return self.did.append(f"发 {tag}")
        if c[:2] == ["gh", "api"] and c[2].endswith("/zip"):
            return stdout.write(next(a["zip"] for a in self.artifacts if c[2] == f"repos/o/r/actions/artifacts/{a['id']}/zip"))
        assert c[:4] == ["gh", "api", "-X", "PATCH"], c
        if self.breaks == "说明":
            raise subprocess.CalledProcessError(1, c)
        change = json.loads(input)
        assert list(change) == ["body"], change
        self.did.append("改说明")
        next(r for r in self.releases if c[4] == f"repos/o/r/releases/{r['id']}").update(change)

    def keep(self, n, content=b"new", **run):
        """mac.yml 检查过、打好了第 n 个提交的包，留在 Artifacts 里。`run`：那次运行哪里不一样。"""
        held, i = io.BytesIO(), len(self.artifacts) + 1
        with zipfile.ZipFile(held, "w") as z:
            z.writestr(file_of(n, "macos-arm64.zip"), content)
        self.artifacts.append({"id": i, "name": f"wishledger-macos-{release(n)['tag_name']}", "expired": False, "created_at": f"2026-01-01T00:00:{i:02}Z", "run": i, "zip": held.getvalue()})
        self.runs[i] = {
            "path": ".github/workflows/mac.yml", "event": "push", "head_branch": "main", "head_sha": release(n)["target_commitish"],
            "repository": {"id": 1}, "head_repository": {"id": 1}, **run,
        }

    def ok(self, *c):
        match c:
            case ["git", "merge-base", _, _, "origin/main"]:
                return self.on_main
            case ["git", "merge-base", _, before, after]:
                # 提交号就是先后
                return before <= after
        return True

    def call(self, what, *args):
        """运行一次，返回它打印的（正常的输出、说的话）。"""
        out, err, self.did = io.StringIO(), io.StringIO(), []
        fake = mock.Mock(run=self.subprocess_run, CalledProcessError=subprocess.CalledProcessError)
        with mock.patch.multiple(d, run=self.run, ok=self.ok, subprocess=fake), mock.patch.dict(os.environ, GH_REPO="o/r"):
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                what(*args)
        return out.getvalue(), err.getvalue()

    def plan(self, n):
        return dict(l.split("=") for l in self.call(d.plan, release(n)["target_commitish"], "7")[0].splitlines())


def asset(name, content=b"x", **other):
    return {"id": 1, "name": name, "state": "uploaded", "size": len(content), "digest": "sha256:" + hashlib.sha256(content).hexdigest(), **other}


def file_of(n, kind):
    return f"wishledger-0.1.0-{release(n)['tag_name']}-{kind}"


def released(n, *more, **other):
    """发过的，有 Linux 和安卓的；`more` 是另外还有的。"""
    r = release(n, **other)
    names = [file_of(n, "linux-amd64.tar.gz"), file_of(n, "android-arm64.apk"), *more]
    body = d.notes(r["tag_name"], r["target_commitish"], names, ["改动"])
    return {**r, "body": body, "assets": [asset(f, id=i) for i, f in enumerate(names)]}


class AddMac(unittest.TestCase):
    def setUp(self):
        there = tempfile.TemporaryDirectory()
        self.addCleanup(there.cleanup)
        # 还没有这个目录
        self.dist, self.mac = pathlib.Path(there.name) / "dist", file_of(3, "macos-arm64.zip")

    def github(self, releases, **other):
        gh = GitHub(releases, **other)
        gh.keep(3)
        return gh

    def add(self, gh, what=d.add_mac):
        return gh.call(what, release(3)["target_commitish"], self.dist)

    def assert_added(self, gh, r):
        self.assertIn(f"`{self.mac}`", r["body"])
        self.assertNotIn(d.MAC_LATER, r["body"])
        self.assertEqual([a["name"] for a in r["assets"] if a["state"] == "uploaded"].count(self.mac), 1)
        self.assertEqual(gh.plan(3)["go"], "false")

    def test_adds_only_the_mac_package_even_to_an_older_release(self):
        for what in [d.add_mac, d.publish]:
            gh = self.github([released(n) for n in range(14)])
            r, before = gh.releases[3], released(3)
            self.assertEqual(gh.plan(3), {"go": "true", "name": r["tag_name"], "only_mac": "true"})
            self.add(gh, what)
            # 没有清理旧的，没有重传别的；说明最后改
            self.assertEqual(gh.did, [f"传 {self.mac}", "改说明"])
            self.assertEqual(r["assets"][:2], before["assets"])
            self.assertEqual(r["body"], d.notes(r["tag_name"], r["target_commitish"], [a["name"] for a in r["assets"]], ["改动"]))
            self.assertEqual(gh.releases[:3] + gh.releases[4:], [released(n) for n in range(14) if n != 3])
            self.assert_added(gh, r)
            self.add(gh, what)
            self.assertEqual(gh.did, [])

    def test_an_interrupted_one_is_finished_next_time(self):
        for breaks, again in [
            ("上传", ["删 releases/assets/901", f"传 {self.mac}", "改说明"]),
            ("内容", [f"传 {self.mac}", "改说明"]),
            ("说明", ["改说明"]),
        ]:
            with self.subTest(breaks):
                gh = self.github([released(3)])
                r, body = gh.releases[0], released(3)["body"]
                gh.breaks = breaks
                with self.assertRaises((subprocess.CalledProcessError, SystemExit)):
                    self.add(gh)
                self.assertEqual(r["body"], body)
                gh.breaks = None
                self.assertEqual(gh.plan(3)["go"], "true")
                self.add(gh)
                self.assertEqual(gh.did, again)
                self.assert_added(gh, r)

    def test_leaves_others_alone(self):
        other = "f" * 64
        for r in [released(3, prerelease=False), released(3, author={"login": "wishledger"}), released(3, target_commitish=release(3)["target_commitish"][:-1] + "1")]:
            gh = self.github([r])
            self.assertEqual(gh.plan(3)["go"], "false")
            with self.assertRaises(SystemExit):
                self.add(gh)
            self.assertEqual(gh.did, [])
        gh = self.github([released(3)])
        gh.tags = {t: other for t in gh.tags}
        self.assertEqual(gh.plan(3)["go"], "false")
        with self.assertRaises(SystemExit):
            self.add(gh)
        # 说明被人改得认不出来了，就不传
        gh = self.github([{**released(3), "body": "自己写的"}])
        with self.assertRaises(SystemExit):
            self.add(gh)
        self.assertEqual(gh.did, [])

    def test_when_there_is_nothing_to_add(self):
        self.assertEqual(self.github([released(3)], mac="cancelled").plan(3)["go"], "false")
        self.assertEqual(self.github([released(3)], on_main=False).plan(3)["go"], "false")
        self.assertEqual(self.github([released(3, self.mac)]).plan(3)["go"], "false")
        # 已经清理掉的旧版不重新发
        for what in [d.add_mac, d.publish]:
            gh = self.github([released(5)])
            self.assertEqual(gh.plan(3)["go"], "false")
            self.add(gh, what)
            self.assertEqual(gh.did, [])

    def test_says_so_when_the_package_is_not_there(self):
        # 没有、过期了：Mac 那次失败，看得出来；CI 重跑时不管它
        for kept in [False, True]:
            gh = GitHub([released(3)])
            if kept:
                gh.keep(3)
                gh.artifacts[0]["expired"] = True
            with self.assertRaisesRegex(SystemExit, "没有 Mac 的包可补"):
                self.add(gh)
            self.assertIn("已经发过了", self.add(gh, d.publish)[1])
            self.assertEqual(gh.did, [])
        # 名字对、里面是别的提交的
        gh = GitHub([released(3)])
        gh.keep(4, head_sha=release(3)["target_commitish"])
        gh.artifacts[0]["name"] = f"wishledger-macos-{release(3)['tag_name']}"
        with self.assertRaises(SystemExit):
            self.add(gh)
        self.assertEqual((gh.did, list(self.dist.iterdir())), ([], []))

    def test_a_new_one_is_still_released(self):
        gh = self.github([released(2)])
        gh.jobs = {"linux-x64": "success"}
        self.assertEqual(gh.plan(3), {"go": "true", "name": release(3)["tag_name"], "only_mac": "false"})
        self.add(gh, d.publish)
        self.assertEqual(gh.did, [f"发 {release(3)['tag_name']}"])

    def test_only_the_mac_part_of_the_notes_changes(self):
        r = released(3)
        added = d.with_mac(r["body"].replace("\n", "\r\n"), self.mac)
        self.assertEqual(d.with_mac(added, self.mac), added)
        self.assertIn("**这次没有**：Linux（", added)
        # 只缺 Mac 的，整行去掉；以前的安卓包名字不同，原样留着
        old = "先看\n\n**下载**\n\n- **安卓（两种）**：`x-android.apk`。装\n\n**这次没有**：Mac（Apple 芯片）。等下一个。\n\n提交 abc。\n"
        added = d.with_mac(old, self.mac)
        self.assertRegex(added, r"下载\*\*\n\n- \*\*Mac（.*\n- \*\*安卓（两种）\*\*：`x-android.apk`。装\n\n提交 abc。\n$")
        self.assertIsNone(d.with_mac(old.replace("Mac（", "别的（"), self.mac))


class Order(unittest.TestCase):
    """CI 和 Mac 两个工作流各自完成，次序随意。照 release.yml 的步骤走，GitHub 是假的。"""

    def setUp(self):
        self.gh, self.said = GitHub([released(1)]), ""

    def step(self, what, n, files=()):
        """publish 那个任务：下载这次运行里做好的包，再运行脚本。没有做包的不下载，也就没有那个目录。"""
        with tempfile.TemporaryDirectory() as there:
            dist = pathlib.Path(there) / "dist"
            if files:
                dist.mkdir()
            for kind in files:
                (dist / file_of(n, kind)).write_bytes(b"new")
            self.said = self.gh.call(what, release(n)["target_commitish"], dist)[1]
        return self.gh.did

    def ci(self, n, linux="success", before_publish=lambda: None):
        self.gh.jobs = {"linux-x64": linux, "android-arm64": "success"}
        p = self.gh.plan(n)
        if p["go"] == "false":
            return None
        self.assertEqual(p["only_mac"], "false")
        before_publish()
        return self.step(d.publish, n, ["linux-amd64.tar.gz", "android-arm64.apk"])

    def mac_done(self, n, before_publish=lambda: None):
        """Mac 的检查通过、打好了包，mac.yml 完成了。"""
        self.gh.keep(n)
        self.gh.jobs = {"macos-arm64": "success"}
        p = self.gh.plan(n)
        if p["go"] == "false":
            return None
        self.assertEqual(p["only_mac"], "true")
        before_publish()
        return self.step(d.add_mac, n)

    def assert_whole(self, *ns):
        """这几版都在，各有一个 Mac 的包，说明也对。"""
        for n in ns:
            [r] = [r for r in self.gh.releases if r["tag_name"] == release(n)["tag_name"]]
            names = [a["name"] for a in r["assets"]]
            self.assertEqual(sorted(names), sorted(file_of(n, k) for k in ["linux-amd64.tar.gz", "android-arm64.apk", "macos-arm64.zip"]))
            self.assertEqual(r["body"].count(f"`{file_of(n, 'macos-arm64.zip')}`"), 1)
            self.assertNotIn(d.MAC_LATER, r["body"])

    ADDED = [f"传 {file_of(2, 'macos-arm64.zip')}", "改说明"]
    RELEASED = [f"发 {release(2)['tag_name']}"]

    def test_ci_first(self):
        self.assertEqual(self.ci(2), self.RELEASED)
        self.assertIn(d.MAC_LATER, self.gh.releases[-1]["body"])
        self.assertEqual(self.mac_done(2), self.ADDED)
        self.assert_whole(2)
        # 重跑哪一边都不再做什么
        self.assertIsNone(self.mac_done(2))
        self.assertIsNone(self.ci(2))
        self.assert_whole(2)

    def test_mac_first(self):
        self.assertEqual(self.mac_done(2), [])
        self.assertIn("还没有发布", self.said)
        self.assertEqual(self.ci(2), self.RELEASED)
        self.assert_whole(2)
        self.assertIsNone(self.mac_done(2))

    def test_at_the_same_time(self):
        # 都已经决定要做了，另一边才做完
        self.assertEqual(self.mac_done(2, before_publish=lambda: self.assertEqual(self.ci(2), self.RELEASED)), [])
        self.assert_whole(2)
        self.setUp()
        self.assertEqual(self.ci(2, before_publish=lambda: self.assertEqual(self.mac_done(2), [])), self.RELEASED)
        self.assert_whole(2)
        # CI 发布时包已经留下、那次还没有结束：一起发，之后不用再做
        self.setUp()
        self.gh.keep(2)
        self.assertEqual(self.ci(2), self.RELEASED)
        self.assertIsNone(self.mac_done(2))
        self.assert_whole(2)

    def test_ci_failed(self):
        self.assertEqual(self.mac_done(2), [])
        self.assertIsNone(self.ci(2, linux="failure"))
        self.assertIsNone(self.ci(2, linux=None))
        self.assertEqual(len(self.gh.releases), 1)
        # 重跑 CI 过了：先前做好的 Mac 的包一起发
        self.assertEqual(self.ci(2), self.RELEASED)
        self.assert_whole(2)

    def test_no_machine(self):
        # 没有分到，或检查、打包失败了：Mac 的结论不是成功，release.yml 不往下做；就算做了，这里也不做
        self.assertEqual(self.ci(2), self.RELEASED)
        for how in ["cancelled", "failure"]:
            self.gh.jobs = {"macos-arm64": how}
            self.assertEqual(self.gh.plan(2)["go"], "false")
            # 还没发时也一样
            self.assertEqual(self.gh.plan(3)["go"], "false")
        self.assertIn(d.MAC_LATER, self.gh.releases[-1]["body"])
        # 重跑成了再补
        self.assertEqual(self.mac_done(2), self.ADDED)
        self.assert_whole(2)

    def test_not_to_be_released(self):
        self.gh.files = ["README.md"]
        self.assertIsNone(self.mac_done(2))
        self.assertIsNone(self.ci(2))
        self.gh.files, self.gh.on_main = ["a.rs"], False
        self.assertIsNone(self.mac_done(2))

    def test_two_pushes_in_a_row(self):
        # 各补各的
        self.ci(2), self.ci(3)
        self.assertEqual(self.mac_done(3), [f"传 {file_of(3, 'macos-arm64.zip')}", "改说明"])
        self.assertEqual(self.mac_done(2), self.ADDED)
        self.assert_whole(2, 3)
        # 前一个排队时被取代，没有发：它的包不会跑到后一个里
        self.setUp()
        self.assertEqual(self.mac_done(2), [])
        self.assertEqual(self.ci(3), [f"发 {release(3)['tag_name']}"])
        self.assertIn(d.MAC_LATER, self.gh.releases[-1]["body"])
        self.assertIsNone(self.mac_done(2))
        self.assertIsNone(self.ci(2))
        self.mac_done(3)
        self.assert_whole(3)

    def test_overtaken_or_removed_while_waiting(self):
        self.assertEqual(self.mac_done(2, before_publish=lambda: self.ci(3)), [])
        self.assertIn("已经有更新的", self.said)
        # 清理掉的旧版
        self.setUp()
        self.ci(2)
        for n in range(3, 3 + d.KEEP):
            self.ci(n)
        self.assertNotIn(release(2)["tag_name"], [r["tag_name"] for r in self.gh.releases])
        count = len(self.gh.releases)
        self.assertIsNone(self.mac_done(2))
        self.assertEqual(self.step(d.add_mac, 2), [])
        self.assertEqual(self.step(d.publish, 2, ["linux-amd64.tar.gz"]), [])
        self.assertEqual(len(self.gh.releases), count)

    def test_only_packages_from_the_checked_commit_are_used(self):
        others = [
            # 从 fork 开的 PR：同名的包，工作流文件也随它改
            {"event": "pull_request", "head_branch": "x", "head_repository": {"id": 2}}, {"event": "pull_request"},
            {"head_repository": {"id": 2}}, {"head_repository": None},
            # 别的分支、别的提交、别的工作流
            {"head_branch": "x"}, {"head_sha": release(1)["target_commitish"]}, {"path": ".github/workflows/ci.yml"}, {"event": "workflow_dispatch"},
        ]
        for fake in others:
            with self.subTest(fake):
                self.setUp()
                self.gh.keep(2)
                self.gh.keep(2, b"fake", **fake)
                self.assertEqual(self.ci(2), self.RELEASED)
                self.assert_whole(2)
                [mac] = [a for a in self.gh.releases[-1]["assets"] if a["name"].endswith(d.MAC)]
                self.assertEqual(mac["digest"], asset("x", b"new")["digest"])
                # 只有假的：发布时当作没有，补的时候说没有
                self.setUp()
                self.gh.keep(2, b"fake", **fake)
                self.assertEqual(self.ci(2), self.RELEASED)
                self.assertIn(d.MAC_LATER, self.gh.releases[-1]["body"])
                with self.assertRaises(SystemExit):
                    self.step(d.add_mac, 2)
                self.assertEqual(self.gh.did, [])

    def test_trouble_with_the_mac_package_does_not_stop_the_others(self):
        self.gh.keep(2)
        self.gh.breaks = "列出"
        self.assertEqual(self.ci(2), self.RELEASED)
        self.assertIn("没有取到", self.said)
        # 补的时候取不到，就是失败
        with self.assertRaises(subprocess.CalledProcessError):
            self.step(d.add_mac, 2)
        self.setUp()
        self.gh.keep(2)
        self.gh.artifacts[0]["zip"] = b"broken"
        self.assertEqual(self.ci(2), self.RELEASED)
        self.assertEqual(len(self.gh.releases[-1]["assets"]), 2)
        self.assertEqual(self.mac_done(2), self.ADDED)
        self.assert_whole(2)


class Licenses(unittest.TestCase):
    def test_reads_expressions(self):
        for good in ["MIT", "MIT/Apache-2.0", "GPL-2.0-only OR MIT", "(MIT OR GPL-3.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception"]:
            self.assertTrue(licenses.allowed(good), good)
        for bad in ["", "GPL-3.0", "MIT AND GPL-3.0", "Apache-2.0 WITH something", "(MIT", "MIT Apache-2.0"]:
            self.assertFalse(licenses.allowed(bad), bad)


if __name__ == "__main__":
    unittest.main()
