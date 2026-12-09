#!/usr/bin/env bash
# PR 规范与目录边界检查，CI（.github/workflows/pr-rules.yml）和本地共用：
#   bash .github/scripts/check-pr.sh title "<PR 标题>"
#   bash .github/scripts/check-pr.sh body "<PR 正文>"
#   bash .github/scripts/check-pr.sh commits <base> <head>
#   bash .github/scripts/check-pr.sh paths <base> <head> <head_ref> [labels_csv]
set -euo pipefail

types='feat|fix|perf|refactor|test|docs|build|ci|chore|revert'
agents='claude-code|codex|antigravity|human'

check_title() {
  local title=$1
  local re="^(${types})(\([a-z0-9-]+\))?!?: [^ ].*$"
  if [[ ! $title =~ $re ]]; then
    echo "::error::标题不是 <type>(<scope>): <summary>：${title}"
    echo "type 只能是 ${types//|/、}；见 AGENTS.md「Git、PR 与审查」"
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

# 按目录所有权检查改动路径（三点 diff 仅看本分支引入的改动，不受 main 前进干扰）
check_paths() {
  local base=$1 head=$2 head_ref=$3 labels=${4:-}
  local wrapped=",${labels},"
  if [[ $wrapped == *",governance,"* ]]; then
    echo "带 governance 标签（用户授权的规则与治理改动，由用户合并），放行目录检查"
    return 0
  fi

  local writer=""
  case "$head_ref" in
    claude/*) writer="claude" ;;
    codex/*) writer="codex" ;;
    antigravity/*) writer="antigravity" ;;
    *)
      local head_agent
      head_agent=$(git log -1 --format='%(trailers:key=Agent,valueonly,separator=%x2C)' "$head" | tr -d '[:space:]')
      if [[ $head_agent == "human" ]]; then
        echo "人类作者提交（Agent=human），放行目录检查"
        return 0
      fi
      echo "::error::分支名「${head_ref}」必须以 claude/、codex/ 或 antigravity/ 开头（见 AGENTS.md「Git、PR 与审查」）"
      return 1
      ;;
  esac

  local has_contract=0
  if [[ $wrapped == *",contract,"* ]]; then
    has_contract=1
  fi
  # delegated：用户授权替别家写代码，只放行三家目录的归属检查；用户维护的文件和契约生成物照旧
  local has_delegated=0
  if [[ $wrapped == *",delegated,"* ]]; then
    has_delegated=1
  fi

  local bad=0 n=0 file
  while IFS= read -r file; do
    file=${file%$'\r'}
    [[ -z $file ]] && continue
    n=$((n + 1))
    case "$file" in
      AGENTS.md|CLAUDE.md|.agents/*|.claude/*|docs/ENGINEERING.md|docs/决策记录.md|docs/架构设计.md|.github/workflows/pr-rules.yml|.github/scripts/*|.github/pull_request_template.md)
        echo "::error::${file} 归用户维护；确经用户授权请给 PR 加 governance 标签并由用户合并"
        bad=1
        ;;
      apps/desktop/src/protocol/generated/*)
        if [[ $writer != "claude" && $has_contract -ne 1 ]]; then
          echo "::error::${file} 是契约生成物；跨写者更新须给 PR 加 contract 标签并由用户合并"
          bad=1
        fi
        ;;
      sidecar/schema/*)
        if [[ $writer != "claude" && $has_contract -ne 1 ]]; then
          echo "::error::${file} 是侧车契约生成物；跨写者更新须给 PR 加 contract 标签并由用户合并"
          bad=1
        fi
        ;;
      apps/*|package.json|pnpm-*|.github/workflows/ci-desktop.yml|sidecar/*|.github/workflows/ci-sidecar.yml)
        if [[ $writer != "claude" && $has_delegated -ne 1 ]]; then
          echo "::error::${file} 归 Claude Code 负责（当前分支写者：${writer}，见 AGENTS.md「谁负责哪块」）"
          bad=1
        fi
        ;;
      crates/*|Cargo.toml|Cargo.lock|rust-toolchain.toml|.github/workflows/ci-core.yml)
        if [[ $writer != "codex" && $has_delegated -ne 1 ]]; then
          echo "::error::${file} 归 Codex 负责（当前分支写者：${writer}，见 AGENTS.md「谁负责哪块」）"
          bad=1
        fi
        ;;
      packs/*|testcases/*)
        if [[ $writer != "antigravity" && $has_delegated -ne 1 ]]; then
          echo "::error::${file} 归 Antigravity 负责（当前分支写者：${writer}，见 AGENTS.md「谁负责哪块」）"
          bad=1
        fi
        ;;
      *)
        ;;
    esac
  done < <(git -c core.quotePath=false diff --name-only "${base}...${head}")

  echo "查了 ${n} 个改动文件（写者=${writer}，contract=${has_contract}，delegated=${has_delegated}）"
  return $bad
}

case ${1:-} in
  title) check_title "${2:?缺标题}" ;;
  body) check_body "${2:-}" ;;
  commits) check_commits "${2:?缺 base}" "${3:?缺 head}" ;;
  paths) check_paths "${2:?缺 base}" "${3:?缺 head}" "${4:?缺 head_ref}" "${5:-}" ;;
  *) echo "用法：check-pr.sh title <标题> | body <正文> | commits <base> <head> | paths <base> <head> <head_ref> [labels]"; exit 2 ;;
esac
