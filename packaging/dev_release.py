#!/usr/bin/env python3
"""自动发布试用版，由 .github/workflows/release.yml 运行。

  dev_release.py name [提交]        这个提交的发布名，如 dev-2026-12-29-071205-60f1008：提交时间（UTC）和提交号
  dev_release.py plan 提交 运行编号    该不该发。运行编号是 CI 的那一次
  dev_release.py publish 提交 目录     把目录里的安装包发成一个预发布，再清理旧的

按名字排就是按 main 的先后排，同一个提交总是同一个名字。用 git 和 gh（要 GH_TOKEN、GH_REPO）。
"""

import datetime, json, os, pathlib, re, subprocess, sys

KEEP = 10
TAG = re.compile(r"dev-\d{4}-\d\d-\d\d-\d{6}-[0-9a-f]{7}")
BOT = "github-actions[bot]"

# 文件名里有它的、是给谁的、怎么装；顺序就是说明里的顺序
PACKAGES = [
    (".deb", "Linux（Ubuntu 22.04、Debian 12 或更新，x86_64）", "`sudo apt install ./文件名`，带桌面版。"),
    (".tar.gz", "别的 Linux（x86_64）", "解开到 `~/.local`：`tar -xzf 文件名 -C ~/.local --strip-components=1`。桌面版要系统里有 WebKitGTK 4.1。"),
    ("-macos-arm64.zip", "Mac（Apple 芯片，macOS 14 或更新）", "解压后把 `wishledger.app` 移到“应用程序”。**没有签名，第一次打开会被拦下**：到“系统设置 → 隐私与安全性”，在下面点“仍要打开”；或者运行 `xattr -dr com.apple.quarantine /Applications/wishledger.app`。"),
    ("-android-arm64", "安卓手机、平板（arm64，Android 13 或更新）", "差不多都是这种。在手机上打开它，允许安装未知来源的应用。"),
    ("-android-x86_64", "安卓（x86_64）", "模拟器，和少数用 Intel、AMD 处理器的设备。"),
    ("-android-universal", "安卓（两种都能用）", "不知道选哪个时用它，下载大一倍。三个装的是同一个应用，可以互相覆盖。"),
]
TEST_SIGNED = "-test-signed.apk"

WARNING = """\
早期试用版：main 有更新就自动发布，自动测试通过了，但没有人逐个试过。只保留最近 {keep} 个。

**先知道这几件事**

- **数据格式随时会变，不迁移旧数据。** 换了版本后说账本的格式不认识、打不开时，先退出 wishledger，再删掉数据目录，或用 `--data-dir` 换一个。里面是应用、设置、历史和密钥，删了找不回来。
  - Linux：`~/.local/share/wishledger`
  - Mac：`~/Library/Application Support/wishledger`
  - 安卓：系统设置 → 应用 → wishledger → 存储 → 清除数据
- **应用会真的移动、改写你的文件，重要的先备份。**
- 换了数据目录或清除数据后，以前做过的操作不能再撤销。
"""


def run(*command):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def ok(*command):
    return subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def api(path, each):
    """一项一项列出来，自己翻页。"""
    return [json.loads(l) for l in run("gh", "api", "--paginate", path, "--jq", each).splitlines()]


def name_of(time, sha):
    return f"dev-{datetime.datetime.fromtimestamp(time, datetime.timezone.utc):%Y-%m-%d-%H%M%S}-{sha[:7]}"


def name(commit="HEAD"):
    time, sha = run("git", "log", "-1", "--format=%ct %H", commit).split()
    return name_of(int(time), sha)


def ours(r):
    """是不是这里自动发的：名字、预发布、谁发的、名字里的提交号，都要对得上。"""
    return bool(
        TAG.fullmatch(r["tag_name"]) and r["prerelease"] and r["author"]["login"] == BOT
        and re.fullmatch(r"[0-9a-f]{40,64}", r["target_commitish"]) and r["target_commitish"].startswith(r["tag_name"][-7:])
    )


def newest(releases):
    return max((r for r in releases if ours(r) and not r["draft"]), key=lambda r: r["tag_name"], default=None)


def to_remove(releases, current):
    """除了最近几个，和没发成留下的草稿。"""
    mine = sorted((r for r in releases if ours(r) and r["tag_name"] != current), key=lambda r: r["tag_name"], reverse=True)
    done = [r for r in mine if not r["draft"]]
    return done[KEEP - 1:] + [r for r in mine if r["draft"]]


def only_docs(files):
    return all(f.startswith("docs/") or f.endswith(".md") for f in files)


def why_not(checks, on_main, name, last, newer, files):
    """不发的原因，没有就是发。`newer`：这个提交在 `last` 之后；`files`：`last` 以来改了哪些。"""
    if checks.get("linux-x64") != "success":
        return "CI 的 Linux 检查没有通过"
    if not on_main:
        return "不在 main 上"
    if last and last["tag_name"] == name:
        return "已经发过了"
    if last and not newer:
        return f"已经发过更新的（{last['tag_name']}）"
    if last and only_docs(files):
        return f"{last['tag_name']} 以来只改了文档"


def releases():
    return api(f"repos/{os.environ['GH_REPO']}/releases?per_page=100", ".[] | {id, tag_name, prerelease, draft, target_commitish, author: {login: .author.login}} | tojson")


def plan(commit, run_id):
    jobs = api(f"repos/{os.environ['GH_REPO']}/actions/runs/{int(run_id)}/jobs?per_page=100", ".jobs[] | {name, conclusion} | tojson")
    checks = {j["name"]: j["conclusion"] for j in jobs}
    last, this = newest(releases()), name(commit)
    before = last and last["target_commitish"]
    newer = bool(last) and ok("git", "merge-base", "--is-ancestor", before, commit)
    files = run("git", "diff", "--name-only", before, commit).splitlines() if newer else []
    why = why_not(checks, ok("git", "merge-base", "--is-ancestor", commit, "origin/main"), this, last, newer, files)
    # Mac 上的检查没通过或没轮到机器时，别的照发
    mac = checks.get("macos-arm64") == "success"
    print(f"{this}：{'不发，' + why if why else '发'}；Mac：{'做' if mac else '不做'}", file=sys.stderr)
    print(f"go={str(not why).lower()}\nname={this}\nmac={str(mac).lower()}")


def notes(this, commit, files, changes):
    out, left = [WARNING.format(keep=KEEP), "**下载**\n"], []
    for mark, who, how in PACKAGES:
        found = next((f for f in files if mark in f), None)
        if not found:
            left.append(who)
            continue
        out.append(f"- **{who}**：`{found}`。{how}")
        if found.endswith(TEST_SIGNED):
            out.append("  - **换版本要先卸载，数据会清空**：这个包用临时的测试签名，每个版本的都不同，不能装在旧版本上面。")
    if left:
        out.append(f"\n**这次没有**：{'；'.join(left)}。没有通过检查，或没有轮到编译的机器；可以用以前的版本，或等下一个。")
    if changes:
        # 不让提交说明里的 @ 提醒到别人
        shown = [f"- {c}".replace("@", "@\u200b") for c in changes[:30]]
        out.append("\n**上一个版本以来的改动**\n\n" + "\n".join(shown + (["- …"] if len(changes) > 30 else [])))
    out.append(f"\n提交 {commit}。`wishledger --version` 会显示 `{this}`。用到的开源软件和许可证在安装包里的 `THIRD-PARTY-LICENSES.txt`。")
    return "\n".join(out) + "\n"


def remove(r):
    """先删标签再删发布：中途失败的话，剩下的发布变成草稿，下次还认得出来。标签被移走过就都不碰。"""
    repo, tag = f"repos/{os.environ['GH_REPO']}", r["tag_name"]
    if not r["draft"]:
        at = json.loads(run("gh", "api", f"{repo}/git/ref/tags/{tag}"))["object"]["sha"]
        if at != r["target_commitish"]:
            print(f"{tag} 的标签不在原来的提交上，不删", file=sys.stderr)
            return
        run("gh", "api", "-X", "DELETE", f"{repo}/git/refs/tags/{tag}")
    run("gh", "api", "-X", "DELETE", f"{repo}/releases/{r['id']}")
    print(f"删掉了旧的 {tag}", file=sys.stderr)


def publish(commit, directory):
    commit = run("git", "rev-parse", commit).strip()
    this, files = name(commit), sorted(p for p in pathlib.Path(directory).rglob("*") if p.is_file())
    if not files:
        sys.exit("一个安装包都没有做出来，不发")
    all_releases = releases()
    last = newest(all_releases)
    if any(r["tag_name"] == this and not r["draft"] for r in all_releases):
        sys.exit(f"{this} 已经发过了")
    changes = run("git", "log", "--first-parent", "--format=%s", f"{last['target_commitish']}..{commit}").splitlines() if last else []
    text = notes(this, commit, [f.name for f in files], changes)
    # gh 先建草稿，全部传完才公开；标签由 GitHub 在公开时建，已有的不会移动
    subprocess.run(["gh", "release", "create", this, "--prerelease", "--target", commit, "--title", this, "--notes-file", "-", *map(str, files)], input=text, text=True, check=True)
    for r in to_remove(releases(), this):
        remove(r)


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["name", *commit] if len(commit) < 2:
            print(name(*commit))
        case ["plan", commit, run_id]:
            plan(commit, run_id)
        case ["publish", commit, directory]:
            publish(commit, directory)
        case _:
            sys.exit(__doc__)
