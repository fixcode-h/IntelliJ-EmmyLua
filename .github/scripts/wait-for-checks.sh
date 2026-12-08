#!/usr/bin/env bash
# 出包门槛：等「同一份代码」上的测试工作流跑完。全部成功（或因路径过滤没有触发）返回 0，有一个失败 / 取消就返回 1。
# 用法：wait-for-checks.sh <sha> <workflow 文件名>...   需要 GH_TOKEN、GH_REPO（dispatch 要 actions: write）。
#
# 测试工作流只在 dev 上跑（main 不再单独跑一遍）：
# - 「同一份代码」= 这个提交，加上它的父提交里文件树和它完全相同的（dev→main 的合并提交，第二个父提交就是 dev 的头）。
#   这些提交上任一次通过就算通过；还在跑就等。
# - 没有文件树相同的父提交（有人直接推到 main）时，dev 上没测过这份代码，手动触发（workflow_dispatch）各工作流再等。
# - 「没触发」的判定用一个共同的起点，路径过滤没触发的工作流不用各等一遍。
set -euo pipefail

sha="$1"
shift

# 刚推上去时工作流可能要几十秒才登记出来；从开始等起超过这个时间还没有就当作没触发
appear_timeout=180
# 最慢的 Verify Plugin 大约 10 分钟，留足余量
finish_timeout=3600
poll=15

commit=$(gh api "repos/$GH_REPO/commits/$sha")
tree=$(jq -r '.commit.tree.sha' <<<"$commit")
candidates=("$sha")
for parent in $(jq -r '.parents[].sha' <<<"$commit"); do
  parent_tree=$(gh api "repos/$GH_REPO/commits/$parent" -q '.commit.tree.sha')
  if [ "$parent_tree" = "$tree" ]; then
    candidates+=("$parent")
  fi
done
echo "认这些提交上的结果（文件树 $tree）：${candidates[*]}"

dispatch=0
if [ "${#candidates[@]}" -eq 1 ]; then
  echo "没有文件树相同的父提交，dev 上没测过这份代码：手动触发测试工作流"
  dispatch=1
  # 出包只在推到 main 时跑，触发在 main 上（期间 main 又被推了的话测的是更新的提交，下面按提交号找不到会报错）
  for wf in "$@"; do
    gh workflow run "$wf" --ref main
  done
fi

runs_of() {
  local wf="$1" all="[]" c runs
  for c in "${candidates[@]}"; do
    runs=$(gh run list --workflow "$wf" --commit "$c" --limit 50 --json databaseId,status,conclusion,event,headBranch \
      -q '[.[] | select(.event == "push" or .event == "workflow_dispatch")]')
    all=$(jq -s 'add' <(echo "$all") <(echo "$runs"))
  done
  echo "$all"
}

start=$SECONDS
declare -A done_wf=()
failed=0

while :; do
  remaining=0
  for wf in "$@"; do
    [ -n "${done_wf[$wf]:-}" ] && continue
    runs=$(runs_of "$wf")
    # 任一候选提交上已经通过：直接算通过
    ok=$(jq -r '[.[] | select(.status == "completed" and .conclusion == "success")] | sort_by(.databaseId) | last | "\(.databaseId) \(.headBranch)" // empty' <<<"$runs")
    if [ -n "$ok" ] && [ "$ok" != "null null" ]; then
      echo "$wf：通过（run ${ok% *}，分支 ${ok#* }）"
      done_wf[$wf]=1
      continue
    fi
    count=$(jq 'length' <<<"$runs")
    if [ "$count" -eq 0 ]; then
      # 手动触发的一定会登记，等不到就是出了问题
      if [ $((SECONDS - start)) -ge $appear_timeout ]; then
        if [ "$dispatch" -eq 1 ]; then
          echo "::error::$wf 手动触发后没有登记出来"
          failed=1
        else
          echo "$wf：这份代码没有触发（路径过滤），跳过"
        fi
        done_wf[$wf]=1
      else
        remaining=1
      fi
      continue
    fi
    pending=$(jq '[.[] | select(.status != "completed")] | length' <<<"$runs")
    if [ "$pending" -gt 0 ]; then
      if [ $((SECONDS - start)) -ge $finish_timeout ]; then
        echo "::error::$wf 超过 $((finish_timeout / 60)) 分钟还没跑完"
        failed=1
        done_wf[$wf]=1
      else
        remaining=1
      fi
      continue
    fi
    # 全部跑完且没有一次成功：以最新一次为准报失败
    latest=$(jq -r 'sort_by(.databaseId) | last | .conclusion' <<<"$runs")
    id=$(jq -r 'sort_by(.databaseId) | last | .databaseId' <<<"$runs")
    echo "::error::$wf 没有通过（$latest），不发版：https://github.com/$GH_REPO/actions/runs/$id"
    failed=1
    done_wf[$wf]=1
  done
  [ "$remaining" -eq 0 ] && break
  sleep "$poll"
done
exit $failed
