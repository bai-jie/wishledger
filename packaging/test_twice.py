#!/usr/bin/env python3
"""跑全部测试，没过的单独重跑一次：只给 GitHub 的 Mac 用，那里又慢又挤，和时间有关的测试偶尔不过。

重跑过了也算过，但在任务上留一条警告，写明是哪几条：要有人去看，可能是真的偶尔才出现的问题。
编译不过、不是某条测试没过的、没过的太多，都不重跑，直接算失败。"""

import re
import subprocess
import sys

TESTS = ["cargo", "test", "--locked", "--no-fail-fast"]
# 更多就不像是偶尔了
MOST = 5


def run(command):
    """边跑边显示，返回结束状态和全部输出。"""
    p = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    lines = []
    for line in p.stdout:
        print(line, end="", flush=True)
        lines.append(line)
    return p.wait(), "".join(lines)


def failed(output):
    """没过的测试的名称，和有几个测试程序没过。"""
    names = re.findall(r"^test (.+) \.\.\. FAILED$", output, re.M)
    return list(dict.fromkeys(names)), len(re.findall(r"^test result: FAILED\.", output, re.M))


def targets(output):
    """结尾列出的没过的测试程序有几个；崩掉的没有 `test result`，也列在这里。"""
    found = re.search(r"^error: (\d+) targets? failed:", output, re.M)
    return int(found[1]) if found else 0


def passed(output):
    return sum(map(int, re.findall(r"^test result: ok\. (\d+) passed", output, re.M)))


def main(run=run):
    code, output = run(TESTS)
    if code == 0:
        return 0
    names, programs = failed(output)
    if not names or targets(output) != programs or len(names) > MOST:
        return code
    print(f"\n{len(names)} 条没过，单独重跑一次：{'、'.join(names)}", flush=True)
    code, output = run([*TESTS, "--", "--exact", *names])
    # 一条都没有跑到的不算过
    if code or passed(output) < len(names):
        return code or 1
    print(f"::warning title=有测试第一次没过::{'、'.join(names)}。重跑过了，但要看一看是不是真的问题")
    return 0


if __name__ == "__main__":
    sys.exit(main())
