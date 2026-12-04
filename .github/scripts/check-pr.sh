#!/usr/bin/env bash
# PR 格式检查，CI（.github/workflows/pr-rules.yml）和本地共用：
#   bash .github/scripts/check-pr.sh title "<PR 标题>"
#   bash .github/scripts/check-pr.sh body "<PR 正文>"
#   bash .github/scripts/check-pr.sh commits <base> <head>   # 本地：commits origin/main HEAD
set -euo pipefail

types='feat|fix|perf|refactor|test|docs|build|ci|chore|revert'
agents='claude-code|codex|antigravity|human'

check_title() {
  local title=$1
  local re="^(${types})(\([a-z0-9-]+\))?!?: [^ ].*$"
  if [[ ! $title =~ $re ]]; then
    echo "::error::标题不是 <type>(<scope>): <summary>：${title}"
    echo "type 只能是 ${types//|/、}；见 AGENTS.md「提交」"
    return 1
  fi
  if (( ${#title} > 72 )); then
    echo "::error::标题 ${#title} 个字符，超过 72：${title}"
    return 1
  fi
  echo "标题合格：${title}"
}

check_commits() {
  local base=$1 head=$2 bad=0 n=0
  local commits
  commits=$(git rev-list --no-merges "${base}..${head}")
  for c in $commits; do
    n=$((n + 1))
    local subject agent model
    subject=$(git log -1 --format='%h %s' "$c")
    agent=$(git log -1 --format='%(trailers:key=Agent,valueonly,separator=%x2C)' "$c" | tr -d '[:space:]')
    model=$(git log -1 --format='%(trailers:key=Model,valueonly,separator=%x2C)' "$c" | tr -d '[:space:]')
    if [[ ! $agent =~ ^(${agents})$ ]]; then
      echo "::error::${subject}：Agent trailer 是「${agent}」，要恰好一个：${agents//|/、}"
      bad=1
    fi
    if [[ $agent != human && -z $model ]]; then
      echo "::error::${subject}：缺 Model trailer（写实际的模型 ID）"
      bad=1
    fi
  done
  echo "查了 ${n} 个提交"
  return $bad
}

# Squash 合并后 main 上的提交正文就是 PR 正文，trailer 要在正文的最后一段，main 上才查得到是谁写的
check_body() {
  local body=$1 parsed agent model
  parsed=$(printf '%s\n' "$body" | tr -d '\r' | git interpret-trailers --parse)
  agent=$(printf '%s\n' "$parsed" | sed -n 's/^Agent: *//p' | tr -d '[:space:]')
  model=$(printf '%s\n' "$parsed" | sed -n 's/^Model: *//p' | tr -d '[:space:]')
  if [[ ! $agent =~ ^(${agents})$ ]]; then
    echo "::error::PR 正文最后一段没有合格的 Agent 行（现在是「${agent}」，要 ${agents//|/、} 之一）；Agent、Model 两行必须是正文的最后两行"
    return 1
  fi
  if [[ $agent != human && -z $model ]]; then
    echo "::error::PR 正文最后一段缺 Model 行"
    return 1
  fi
  echo "正文 trailer 合格：Agent=${agent} Model=${model}"
}

case ${1:-} in
  title) check_title "${2:?缺标题}" ;;
  body) check_body "${2:-}" ;;
  commits) check_commits "${2:?缺 base}" "${3:?缺 head}" ;;
  *) echo "用法：check-pr.sh title <标题> | body <正文> | commits <base> <head>"; exit 2 ;;
esac
