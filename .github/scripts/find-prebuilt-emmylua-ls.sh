#!/usr/bin/env bash
# 出包时复用 dev 上已经编好的 emmylua_ls：找一次成功的 emmylua-ls.yml（push 到 dev 触发、带全平台编译），
# 它那个提交的 emmylua_ls 源码、编译脚本和工作流和当前提交完全相同，就把它的各平台产物下载到 <输出目录>/emmylua-ls-<平台>/。
# 用法：find-prebuilt-emmylua-ls.sh <输出目录>   需要 GH_TOKEN、GH_REPO，仓库要有完整历史（checkout fetch-depth: 0）。
# 结果写到 $GITHUB_OUTPUT 的 found=true/false；出任何问题都给 false，由出包流水线现编，不让出包失败。
set -uo pipefail

out="$1"
platforms=(win32-x64 win32-arm64 darwin-x64 darwin-arm64 linux-x64 linux-arm64)
paths=(native/emmylua-analyzer-rust .github/scripts/build-emmylua-ls.sh .github/workflows/emmylua-ls.yml)

result() {
  echo "found=$1" >> "${GITHUB_OUTPUT:-/dev/null}"
  exit 0
}

source_key() {
  local p
  for p in "${paths[@]}"; do
    git rev-parse -q --verify "$1:$p" || echo "missing:$p"
  done
}

want=$(source_key HEAD)
# 刚合进 dev 就出包时，dev 上那次编译可能还在跑：源码相同就等它跑完（比再编一遍快），没成功再往下找
wait_limit=2700
runs=$(gh run list --workflow emmylua-ls.yml --branch dev --event push --limit 30 \
  --json databaseId,headSha,status,conclusion -q '.[] | select(.status != "completed" or .conclusion == "success") | "\(.databaseId) \(.headSha)"') || result false

while read -r id head; do
  [ -n "${id:-}" ] || continue
  git cat-file -e "$head^{commit}" 2>/dev/null || continue
  [ "$(source_key "$head")" = "$want" ] || continue
  waited=0
  while :; do
    state=$(gh run view "$id" --json status,conclusion -q '.status + ":" + .conclusion') || state="unknown:"
    case "$state" in
      completed:*) break ;;
    esac
    if [ "$waited" -ge "$wait_limit" ]; then
      break
    fi
    echo "run $id（$head）源码相同、还在跑，等它"
    sleep 30
    waited=$((waited + 30))
  done
  if [ "$state" != "completed:success" ]; then
    echo "run $id 没有成功（$state），继续找"
    continue
  fi
  echo "emmylua_ls 源码和 run $id（$head）相同，复用它的产物"
  rm -rf "$out"
  mkdir -p "$out"
  if ! gh run download "$id" -p 'emmylua-ls-*' -D "$out"; then
    echo "run $id 的产物下载失败（可能已过期），继续找"
    continue
  fi
  complete=1
  for platform in "${platforms[@]}"; do
    if ! ls "$out/emmylua-ls-$platform"/emmylua_ls* >/dev/null 2>&1; then
      echo "run $id 缺 $platform 的产物，继续找"
      complete=0
    fi
  done
  if [ "$complete" -eq 1 ]; then
    find "$out" -type f | sort
    result true
  fi
done <<<"$runs"

echo "没有源码相同的已编产物，现编"
result false
