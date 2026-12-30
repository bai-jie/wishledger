#!/usr/bin/env python3
"""自动发布试用版，由 .github/workflows/release.yml 运行。

  dev_release.py name [提交]        这个提交的发布名，如 dev-2026-12-29-071205-60f1008：提交时间（UTC）和提交号
  dev_release.py plan 提交 运行编号    该不该发，或该不该补 Mac 的包。运行编号是 CI 或 Mac 的那一次
  dev_release.py publish 提交 目录     把目录里的安装包发成一个预发布，再清理旧的；已经发过就只补 Mac 的包。mac.yml 已经留下包的，一起发
  dev_release.py add-mac 提交 目录     取 mac.yml 留下的包补上：别的文件不动，不清理，还没发布就不做，留给 publish

按名字排就是按 main 的先后排，同一个提交总是同一个名字。用 git 和 gh（要 GH_TOKEN、GH_REPO）。
"""

import datetime, hashlib, json, os, pathlib, re, subprocess, sys, zipfile

KEEP = 10
TAG = re.compile(r"dev-\d{4}-\d\d-\d\d-\d{6}-[0-9a-f]{7}")
BOT = "github-actions[bot]"
MAC = "-macos-arm64.zip"

# 文件名里有它的、是给谁的、怎么装；顺序就是说明里的顺序
PACKAGES = [
    (".deb", "Linux（Ubuntu 22.04、Debian 12 或更新，x86_64）", "`sudo apt install ./文件名`，带桌面版。"),
    (".tar.gz", "别的 Linux（x86_64）", "解开到 `~/.local`：`tar -xzf 文件名 -C ~/.local --strip-components=1`。桌面版要系统里有 WebKitGTK 4.1。"),
    (MAC, "Mac（Apple 芯片，macOS 14 或更新）", "解压后把 `wishledger.app` 移到“应用程序”。**没有签名，第一次打开会被拦下**：到“系统设置 → 隐私与安全性”，在下面点“仍要打开”；或者运行 `xattr -dr com.apple.quarantine /Applications/wishledger.app`。"),
    ("-android-arm64", "安卓手机、平板（arm64，Android 13 或更新）", "差不多都是这种。在手机上打开它，允许安装未知来源的应用。"),
    ("-android-x86_64", "安卓（x86_64）", "模拟器，和少数用 Intel、AMD 处理器的设备。"),
    ("-android-universal", "安卓（两种都能用）", "不知道选哪个时用它，下载大一倍。三个装的是同一个应用，可以互相覆盖。"),
]
TEST_SIGNED = "-test-signed.apk"
MAC_LATER = "**Mac 的另外做**：检查通过、做好了会补在上面。一直没有的，是检查没有通过或没有轮到机器，可以用以前的版本，或等下一个。"

WARNING = """\
早期试用版：main 有更新就自动发布，自动测试通过了，但没有人逐个试过。只保留最近 {keep} 个。

**先知道这几件事**

- **数据格式随时会变。** 2026-12-29 起的版本（数据格式 24）留下的数据，更新后第一次打开时会先备份再自动升级；升级后不能再用回旧版本。更旧的数据打不开，这时先退出 wishledger，再删掉数据目录，或用 `--data-dir` 换一个。里面是应用、设置、历史和密钥，删了找不回来。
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


def why_not(on_main, name, last, newer, files):
    """不发的原因，没有就是发。`newer`：这个提交在 `last` 之后；`files`：`last` 以来改了哪些。"""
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


def find(releases, this):
    return next((r for r in releases if r["tag_name"] == this and not r["draft"]), None)


def tag_at(tag):
    return json.loads(run("gh", "api", f"repos/{os.environ['GH_REPO']}/git/ref/tags/{tag}"))["object"]["sha"]


def why_not_add(commit, r):
    """已有的发布 `r` 能不能动：要是自动发的试用版，正是这个提交的，标签也没有被移走。"""
    if not ours(r) or r["target_commitish"] != commit:
        return f"{r['tag_name']} 不是这个提交自动发的试用版，不碰"
    if tag_at(r["tag_name"]) != commit:
        return f"{r['tag_name']} 的标签不在原来的提交上，不碰"


def full(r):
    """连说明和附件一起取。"""
    return json.loads(run("gh", "api", f"repos/{os.environ['GH_REPO']}/releases/{r['id']}"))


def assets(r, uploaded=True):
    """传完的附件；`uploaded=False` 是传到一半断了留下的。"""
    return [a for a in r["assets"] if (a["state"] == "uploaded") == uploaded]


def mac_of(r):
    return next((a for a in assets(r) if a["name"].endswith(MAC)), None)


def why_not_mac(commit, r, checks, on_main):
    """已经发过的，不用补 Mac 的原因，没有就是补。"""
    if not on_main:
        return "不在 main 上"
    if why := why_not_add(commit, r):
        return why
    r = full(r)
    if there := mac_of(r):
        # 传完了包、没来得及改说明的，还要改说明
        return "已经发过了，Mac 的也有" if f"`{there['name']}`" in r["body"] else None
    if checks.get("macos-arm64") != "success":
        return "已经发过了；Mac 的检查通过、打好包后会另外补"


def plan(commit, run_id):
    # 重跑很久以前的 CI 时，提交可能已经不在仓库里
    if not ok("git", "cat-file", "-e", f"{commit}^{{commit}}"):
        print("不发，这个提交不在 main 上", file=sys.stderr)
        print("go=false\nname=\nonly_mac=false")
        return
    jobs = api(f"repos/{os.environ['GH_REPO']}/actions/runs/{int(run_id)}/jobs?per_page=100", ".jobs[] | {name, conclusion} | tojson")
    checks = {j["name"]: j["conclusion"] for j in jobs}
    on_main = ok("git", "merge-base", "--is-ancestor", commit, "origin/main")
    all_releases, this = releases(), name(commit)
    if done := find(all_releases, this):
        why = why_not_mac(commit, done, checks, on_main)
        print(f"{this}：{'不补，' + why if why else '补上 Mac 的包'}", file=sys.stderr)
        print(f"go={str(not why).lower()}\nname={this}\nonly_mac=true")
        return
    last = newest(all_releases)
    before = last and last["target_commitish"]
    newer = bool(last) and ok("git", "merge-base", "--is-ancestor", before, commit)
    files = run("git", "diff", "--name-only", before, commit).splitlines() if newer else []
    why = why_not(on_main, this, last, newer, files)
    # Mac 单独检查、打包，常常晚做完。先做完的也往下走：排队轮到它时，CI 那边可能已经发了
    only_mac = "macos-arm64" in checks and "linux-x64" not in checks
    needed = "macos-arm64" if only_mac else "linux-x64"
    if checks.get(needed) != "success":
        why = f"{needed} 的检查没有通过"
    print(f"{this}：{'不做，' + why if why else '发布了就补上 Mac 的包' if only_mac else '发'}", file=sys.stderr)
    print(f"go={str(not why).lower()}\nname={this}\nonly_mac={str(only_mac).lower()}")


def line(file, who, how):
    return f"- **{who}**：`{file}`。{how}"


def notes(this, commit, files, changes):
    out, left = [WARNING.format(keep=KEEP), "**下载**\n"], []
    for mark, who, how in PACKAGES:
        found = next((f for f in files if mark in f), None)
        if not found:
            if mark != MAC:
                left.append(who)
            continue
        out.append(line(found, who, how))
        if found.endswith(TEST_SIGNED):
            out.append("  - **换版本要先卸载，数据会清空**：这个包用临时的测试签名，每个版本的都不同，不能装在旧版本上面。")
    if not any(MAC in f for f in files):
        out.append(f"\n{MAC_LATER}")
    if left:
        out.append(f"\n**这次没有**：{'；'.join(left)}。没有通过检查，或没有轮到编译的机器；可以用以前的版本，或等下一个。")
    if changes:
        # 不让提交说明里的 @ 提醒到别人
        shown = [f"- {c}".replace("@", "@\u200b") for c in changes[:30]]
        out.append("\n**上一个版本以来的改动**\n\n" + "\n".join(shown + (["- …"] if len(changes) > 30 else [])))
    out.append(f"\n提交 {commit}。`wishledger --version` 会显示 `{this}`。用到的开源软件和许可证在安装包里的 `THIRD-PARTY-LICENSES.txt`。")
    return "\n".join(out) + "\n"


def with_mac(body, file):
    """说明里加上 Mac 的包，去掉说它还没有的话。别的字不动：旧版的包可能不是现在这样命名的。认不出来就是 None。"""
    body = body.replace("\r\n", "\n")
    if f"`{file}`" in body:
        return body
    parts = re.fullmatch(r"(.*?\n\*\*下载\*\*\n\n)((?:(?:- |  )[^\n]*\n)*)(.*)", body, re.S)
    if not parts:
        return None
    before, have, after = parts.groups()
    if after.startswith(f"\n{MAC_LATER}\n"):
        after = after.removeprefix(f"\n{MAC_LATER}\n")
    elif old := re.match(r"\n\*\*这次没有\*\*：(.*?)。(.*?\n)", after):
        # 以前和别的平台写在一起
        kept = [x for x in old[1].split("；") if not x.startswith("Mac（")]
        if kept == old[1].split("；"):
            return None
        after = (f"\n**这次没有**：{'；'.join(kept)}。{old[2]}" if kept else "") + after[old.end():]
    else:
        return None
    _, who, how = next(p for p in PACKAGES if p[0] == MAC)
    at = have.find("- **安卓")
    at = len(have) if at < 0 else at
    have = have[:at] + line(file, who, how) + "\n" + have[at:]
    return before + have + after


def remove(r):
    """先删标签再删发布：中途失败的话，剩下的发布变成草稿，下次还认得出来。标签被移走过就都不碰。"""
    repo, tag = f"repos/{os.environ['GH_REPO']}", r["tag_name"]
    if not r["draft"]:
        if tag_at(tag) != r["target_commitish"]:
            print(f"{tag} 的标签不在原来的提交上，不删", file=sys.stderr)
            return
        run("gh", "api", "-X", "DELETE", f"{repo}/git/refs/tags/{tag}")
    run("gh", "api", "-X", "DELETE", f"{repo}/releases/{r['id']}")
    print(f"删掉了旧的 {tag}", file=sys.stderr)


def packages(directory):
    return sorted(p for p in pathlib.Path(directory).rglob("*") if p.is_file())


def trusted(r, commit):
    """这次运行是不是推送到 main 的 `commit` 引起的 mac.yml：检查过了才打的包。从 fork 开的 PR 也能在这里留下同名的包，不能只认名字；
    推送引起的，用的是那个提交自己的工作流文件，能推送到这里的 main 的人才做得到。"""
    return bool(
        r["path"].split("@")[0] == ".github/workflows/mac.yml" and r["event"] == "push"
        and r["head_branch"] == "main" and r["head_sha"] == commit
        and r["head_repository"] and r["head_repository"]["id"] == r["repository"]["id"]
    )


def mac_in(directory, this):
    return next((f for f in packages(directory) if f.name.endswith(f"-{this}{MAC}")), None)


def fetch_mac(commit, directory):
    """mac.yml 打好的包留在它的 Artifacts 里：取来放进目录。没有就什么都不放。"""
    repo, this = f"repos/{os.environ['GH_REPO']}", name(commit)
    directory, artifact = pathlib.Path(directory), f"wishledger-macos-{this}"
    if mac_in(directory, this):
        return
    # 这次运行里没有打包时，还没有这个目录
    directory.mkdir(exist_ok=True)
    found = api(f"{repo}/actions/artifacts?per_page=100&name={artifact}", ".artifacts[] | {id, name, expired, created_at, run: .workflow_run.id} | tojson")
    for a in sorted(found, key=lambda a: a["created_at"], reverse=True):
        if a["name"] != artifact or a["expired"] or not a["run"] or not trusted(json.loads(run("gh", "api", f"{repo}/actions/runs/{a['run']}")), commit):
            continue
        # 按编号取，取到的就是核对过的那个
        zipped = directory / "mac.zip.part"
        try:
            with zipped.open("wb") as f:
                subprocess.run(["gh", "api", f"{repo}/actions/artifacts/{a['id']}/zip"], stdout=f, check=True)
            with zipfile.ZipFile(zipped) as z:
                file = next((n for n in z.namelist() if n.endswith(f"-{this}{MAC}")), None)
                if file:
                    z.extract(file, directory)
                    return print("取到了 Mac 的包", file=sys.stderr)
        finally:
            zipped.unlink(missing_ok=True)


def add_mac(commit, directory):
    """给已经发了的补上 Mac 的包：先传，核对过，最后才改说明。中途断了，再跑一次接着做。"""
    repo = f"repos/{os.environ['GH_REPO']}"
    commit = run("git", "rev-parse", commit).strip()
    this = name(commit)
    all_releases = releases()
    r = find(all_releases, this)
    if not r:
        last = newest(all_releases)
        why = f"已经有更新的（{last['tag_name']}）" if last and last["tag_name"] > this else "还没有发布；CI 通过后发布时会带上它"
        return print(f"{this} 不补：{why}", file=sys.stderr)
    if why := why_not_add(commit, r):
        sys.exit(why)
    r = full(r)
    there = mac_of(r)
    # 先确认说明改得了，免得传完了说明还写着没有
    if with_mac(r["body"], there["name"] if there else MAC) is None:
        sys.exit(f"{this} 的说明认不出来，不知道怎么改，不补")
    if not there:
        fetch_mac(commit, directory)
        file = mac_in(directory, this)
        if not file:
            sys.exit(f"{this} 没有 Mac 的包可补：mac.yml 没有打包，或留着的过期了；重跑那个提交的 Mac 检查")
        for a in assets(r, uploaded=False):
            if a["name"].endswith(MAC):
                run("gh", "api", "-X", "DELETE", f"{repo}/releases/assets/{a['id']}")
        run("gh", "release", "upload", this, str(file))
        r = full(r)
        a = mac_of(r)
        if not a:
            sys.exit(f"{file.name} 没有传完，说明没有改；再跑一次")
        if a["size"] != file.stat().st_size or a.get("digest") not in (None, "sha256:" + hashlib.sha256(file.read_bytes()).hexdigest()):
            run("gh", "api", "-X", "DELETE", f"{repo}/releases/assets/{a['id']}")
            sys.exit(f"{file.name} 传上去的和做出来的不一样，删掉了，说明没有改；再跑一次")
    file = mac_of(r)["name"]
    if f"`{file}`" not in r["body"]:
        # 只改说明这一项，是不是预发布、是不是最新都不动
        subprocess.run(["gh", "api", "-X", "PATCH", f"{repo}/releases/{r['id']}", "--input", "-"], input=json.dumps({"body": with_mac(r["body"], file)}), text=True, check=True, stdout=subprocess.DEVNULL)
    print(f"{this} 有 Mac 的包了", file=sys.stderr)


def publish(commit, directory):
    commit = run("git", "rev-parse", commit).strip()
    this = name(commit)
    try:
        fetch_mac(commit, directory)
    except (subprocess.CalledProcessError, zipfile.BadZipFile) as e:
        print(f"Mac 的包没有取到（{e}），别的照发；重跑那个提交的 Mac 检查可以再补", file=sys.stderr)
    files, all_releases = packages(directory), releases()
    if find(all_releases, this):
        return add_mac(commit, directory) if mac_in(directory, this) else print(f"{this} 已经发过了", file=sys.stderr)
    if not files:
        sys.exit("一个安装包都没有做出来，不发")
    last = newest(all_releases)
    # 重跑的不和别的排队，打包时可能已经发了更新的
    if last and last["tag_name"] > this:
        return print(f"已经发过更新的（{last['tag_name']}），不发", file=sys.stderr)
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
        case ["add-mac", commit, directory]:
            add_mac(commit, directory)
        case _:
            sys.exit(__doc__)
