"""python3 -m unittest discover -s packaging"""

import unittest

import dev_release as d
import licenses

SHA = "60f10086" + "0" * 56


def release(n, **other):
    sha = f"{n:07x}" + "0" * 57
    r = {"id": n, "tag_name": d.name_of(1_800_000_000 + n, sha), "prerelease": True, "draft": False, "target_commitish": sha, "author": {"login": d.BOT}}
    return {**r, **other}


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


class Licenses(unittest.TestCase):
    def test_reads_expressions(self):
        for good in ["MIT", "MIT/Apache-2.0", "GPL-2.0-only OR MIT", "(MIT OR GPL-3.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception"]:
            self.assertTrue(licenses.allowed(good), good)
        for bad in ["", "GPL-3.0", "MIT AND GPL-3.0", "Apache-2.0 WITH something", "(MIT", "MIT Apache-2.0"]:
            self.assertFalse(licenses.allowed(bad), bad)


if __name__ == "__main__":
    unittest.main()
