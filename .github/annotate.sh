#!/usr/bin/env bash
# 把 cargo 日志里的失败写成注解：在运行页面上直接看得到，不用翻日志
set -u
text=$(grep -E -A6 "panicked at|^error|^test .* FAILED" "$1" | head -c 6000)
[ -n "$text" ] || text=$(tail -n 30 "$1")
text=${text//'%'/'%25'}
text=${text//$'\r'/}
text=${text//$'\n'/'%0A'}
echo "::error title=cargo::$text"
