"""python3 -m unittest discover -s packaging"""

import contextlib, hashlib, io, json, os, pathlib, subprocess, tempfile, unittest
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
        good, last = {"linux-x64": "success", "macos-arm64": "cancelled"}, release(1)
        self.assertIsNone(d.why_not(good, True, "x", None, False, []))
        self.assertIsNone(d.why_not(good, True, "x", last, True, ["docs/a.md", "crates/a.rs"]))
        for why, args in {
            "没有通过": ({"linux-x64": "failure"}, True, "x", None, False, []),
            "不在 main": (good, False, "x", None, False, []),
            "已经发过了": (good, True, last["tag_name"], last, True, []),
            "更新的": (good, True, "x", last, False, []),
            "只改了文档": (good, True, "x", last, True, ["docs/a.txt", "README.md"]),
        }.items():
            self.assertIn(why, d.why_not(*args))

    def test_notes_say_what_is_missing(self):
        n = "wishledger-0.1.0-dev-2026-12-29-071205-60f1008"
        text = d.notes("dev-x", SHA, [f"{n}_amd64.deb", f"{n}-linux-amd64.tar.gz", f"{n}-android-arm64-test-signed.apk"], ["谢谢 @someone"])
        self.assertIn("**这次没有**：Mac", text)
        self.assertIn("换版本要先卸载", text)
        self.assertNotIn("@someone", text)
        text = d.notes("dev-x", SHA, [f"{n}-android-universal.apk", f"{n}-android-arm64.apk", f"{n}-android-x86_64.apk", f"{n}-macos-arm64.zip"], [])
        for kind in ["android-arm64.apk", "android-x86_64.apk", "android-universal.apk", "macos-arm64.zip"]:
            self.assertEqual(text.count(f"`{n}-{kind}`"), 1, kind)
        self.assertIn("**这次没有**：Linux", text)
        self.assertIn("仍要打开", text)
        self.assertNotIn("换版本要先卸载", text)


class GitHub:
    """假的 gh 和 git，只认用到的几句；别的一律报错。"""

    def __init__(self, releases, on_main=True, mac="success"):
        self.releases, self.on_main, self.mac = releases, on_main, mac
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
                return "a.rs\n"
            case ["gh", "api", "--paginate", path, *_]:
                jobs = [{"name": "linux-x64", "conclusion": "success"}, {"name": "macos-arm64", "conclusion": self.mac}]
                return "\n".join(map(json.dumps, jobs if "/jobs" in path else self.releases))
            case ["gh", "api", "-X", "DELETE", path]:
                self.did.append(f"删 {path.removeprefix('repos/o/r/')}")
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

    def subprocess_run(self, c, input, **_):
        if c[:3] == ["gh", "release", "create"]:
            return self.did.append(f"发 {c[3]}")
        assert c[:4] == ["gh", "api", "-X", "PATCH"], c
        if self.breaks == "说明":
            raise subprocess.CalledProcessError(1, c)
        change = json.loads(input)
        assert list(change) == ["body"], change
        self.did.append("改说明")
        next(r for r in self.releases if c[4] == f"repos/o/r/releases/{r['id']}").update(change)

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
        fake = mock.Mock(run=self.subprocess_run)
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
        self.dist, self.mac = pathlib.Path(there.name), file_of(3, "macos-arm64.zip")
        # Release 那次自己重跑时，别的包也会一起下载下来
        for kind in ["linux-amd64.tar.gz", "android-arm64.apk", "macos-arm64.zip"]:
            (self.dist / file_of(3, kind)).write_bytes(b"new")

    def add(self, gh, what=d.add_mac):
        return gh.call(what, release(3)["target_commitish"], self.dist)

    def assert_added(self, gh, r):
        self.assertIn(f"`{self.mac}`", r["body"])
        self.assertNotIn("**这次没有**：Mac", r["body"])
        self.assertEqual([a["name"] for a in r["assets"] if a["state"] == "uploaded"].count(self.mac), 1)
        self.assertEqual(gh.plan(3)["go"], "false")

    def test_adds_only_the_mac_package_even_to_an_older_release(self):
        for what in [d.add_mac, d.publish]:
            gh = GitHub([released(n) for n in range(14)])
            r, before = gh.releases[3], released(3)
            self.assertEqual(gh.plan(3), {"go": "true", "name": r["tag_name"], "mac": "true", "only_mac": "true"})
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
        for breaks, plan, again in [
            ("上传", ("true", "true"), ["删 releases/assets/901", f"传 {self.mac}", "改说明"]),
            ("内容", ("true", "true"), [f"传 {self.mac}", "改说明"]),
            ("说明", ("true", "false"), ["改说明"]),
        ]:
            with self.subTest(breaks):
                gh = GitHub([released(3)])
                r, body = gh.releases[0], released(3)["body"]
                gh.breaks = breaks
                with self.assertRaises((subprocess.CalledProcessError, SystemExit)):
                    self.add(gh)
                self.assertEqual(r["body"], body)
                gh.breaks, p = None, gh.plan(3)
                self.assertEqual((p["go"], p["mac"]), plan)
                self.add(gh)
                self.assertEqual(gh.did, again)
                self.assert_added(gh, r)

    def test_leaves_others_alone(self):
        other = "f" * 64
        for r in [released(3, prerelease=False), released(3, author={"login": "wishledger"}), released(3, target_commitish=release(3)["target_commitish"][:-1] + "1")]:
            gh = GitHub([r])
            self.assertEqual(gh.plan(3)["go"], "false")
            with self.assertRaises(SystemExit):
                self.add(gh)
            self.assertEqual(gh.did, [])
        gh = GitHub([released(3)])
        gh.tags = {t: other for t in gh.tags}
        self.assertEqual(gh.plan(3)["go"], "false")
        with self.assertRaises(SystemExit):
            self.add(gh)
        # 说明被人改得认不出来了，就不传
        gh = GitHub([{**released(3), "body": "自己写的"}])
        with self.assertRaises(SystemExit):
            self.add(gh)
        self.assertEqual(gh.did, [])

    def test_when_there_is_nothing_to_add(self):
        self.assertEqual(GitHub([released(3)], mac="cancelled").plan(3)["go"], "false")
        self.assertEqual(GitHub([released(3)], on_main=False).plan(3)["go"], "false")
        self.assertEqual(GitHub([released(3, self.mac)]).plan(3)["go"], "false")
        # 已经清理掉的旧版不重新发
        for what in [d.add_mac, d.publish]:
            gh = GitHub([released(5)])
            self.assertEqual(gh.plan(3)["go"], "false")
            self.add(gh, what)
            self.assertEqual(gh.did, [])
        # 打包没成，或做出来的是别的提交的
        (self.dist / self.mac).rename(self.dist / file_of(4, "macos-arm64.zip"))
        gh = GitHub([released(3)])
        self.assertIn("没有 Mac", self.add(gh)[1])
        self.assertEqual(gh.did, [])

    def test_a_new_one_is_still_released(self):
        gh = GitHub([released(2)])
        self.assertEqual(gh.plan(3), {"go": "true", "name": release(3)["tag_name"], "mac": "true", "only_mac": "false"})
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


class Licenses(unittest.TestCase):
    def test_reads_expressions(self):
        for good in ["MIT", "MIT/Apache-2.0", "GPL-2.0-only OR MIT", "(MIT OR GPL-3.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception"]:
            self.assertTrue(licenses.allowed(good), good)
        for bad in ["", "GPL-3.0", "MIT AND GPL-3.0", "Apache-2.0 WITH something", "(MIT", "MIT Apache-2.0"]:
            self.assertFalse(licenses.allowed(bad), bad)


if __name__ == "__main__":
    unittest.main()
