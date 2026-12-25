#!/bin/sh
# Sets up Claude Code and Codex to use your OpenGateway.
main() {
  set -eu
  umask 077
  gate='{origin}'
  code='{code}'
  so_far="Nothing was changed."
  command -v curl >/dev/null 2>&1 || stop "curl is needed and was not found."
  [ -n "${HOME:-}" ] || stop "HOME is not set."
  claude_dir=${CLAUDE_CONFIG_DIR:-$HOME/.claude}
  codex_dir=${CODEX_HOME:-$HOME/.codex}
  mkdir -p "$claude_dir" "$codex_dir" || stop "Cannot make $claude_dir and $codex_dir."
  claude=$(target "$claude_dir/settings.json")
  codex=$(target "$codex_dir/config.toml")
  work=$(mktemp -d) || stop "Cannot make a temporary folder."
  trap 'rm -rf "$work"; rm -f "$claude.new.$$" "$codex.new.$$"' EXIT
  trap 'exit 1' HUP INT TERM

  # Both files are read and merged once before the code is used up.
  merge claude "$claude" "$code" "$work/claude"
  merge codex "$codex" "$code" "$work/codex"

  name=$(hostname -s 2>/dev/null || uname -n)
  zone=$(readlink /etc/localtime 2>/dev/null || true)
  case $zone in
    *zoneinfo/*) zone=${zone##*zoneinfo/} ;;
    *) zone=$(cat /etc/timezone 2>/dev/null || true) ;;
  esac
  { grep -ho 'og_[A-Za-z0-9]\{40\}' "$claude" "$codex" 2>/dev/null || true; } | head -n 1 | tr -d '\n' >"$work/old"
  key=$(fetch "$work/key" --data-urlencode "name=$name" --data-urlencode "zone=${TZ:-$zone}" \
    --data-urlencode "old@$work/old" "$gate/join/$code")

  merge claude "$claude" "$key" "$work/claude"
  merge codex "$codex" "$key" "$work/codex"

  kept=0
  for program in claude codex; do
    [ $program = claude ] && file=$claude || file=$codex
    [ -f "$file" ] || continue
    # A new key alone is not worth a copy.
    [ "$(without_key "$file")" != "$(without_key "$work/$program")" ] || continue
    kept=1
    copy=$file.before-opengateway
    number=1
    while [ -e "$copy" ]; do
      number=$((number + 1))
      copy=$file.$number.before-opengateway
    done
    { cp -p "$file" "$file.new.$$" && chmod 600 "$file.new.$$" && mv "$file.new.$$" "$copy"; } ||
      stop "Cannot keep a copy of $file. $so_far"
  done
  put "$work/claude" "$claude"
  so_far="Claude Code is set up, Codex is not. For a new line open $gate/admin/computers"
  put "$work/codex" "$codex"

  cd "$work"
  claude_said=missing
  codex_said=missing
  if command -v claude >/dev/null 2>&1; then
    echo "Asking through Claude Code ..."
    claude_said=$(ask claude -p "Reply with the word ok.")
  fi
  if command -v codex >/dev/null 2>&1; then
    echo "Asking through Codex ..."
    codex_said=$(ask codex exec --skip-git-repo-check "Reply with the word ok.")
  fi
  so_far="The settings are written."
  authorize "$key"
  fetch "$work/done" --get -K "$work/authorization" \
    --data-urlencode "wanted=$name" -d "claude=$claude_said" -d "codex=$codex_said" -d "kept=$kept" \
    "$gate/join/done"
  for said in "$work"/*.said; do
    [ -s "$said" ] || continue
    program=${said##*/}
    echo "What ${program%.said} printed:"
    tail -n 5 "$said"
  done
  for file in "$claude" "$codex"; do
    git -C "$(dirname "$file")" ls-files --error-unmatch "$file" >/dev/null 2>&1 || continue
    echo "$file is kept in git and holds the key of this computer now. Do not publish it."
  done
  for variable in ANTHROPIC_API_KEY ANTHROPIC_BASE_URL CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_VERTEX; do
    eval "set_to=\${$variable:-}"
    [ -z "$set_to" ] || echo "$variable is set in this shell. Remove it where your shell sets it."
  done
}

stop() {
  printf '%s\n' "$1" >&2
  exit 1
}

# The file a link points to, so that the link stays a link.
target() {
  file=$1
  hops=0
  while [ -h "$file" ] && [ "$hops" -lt 40 ]; do
    to=$(readlink "$file")
    case $to in
      /*) file=$to ;;
      *) file=$(dirname "$file")/$to ;;
    esac
    hops=$((hops + 1))
  done
  printf '%s' "$file"
}

# curl into a file, printing the answer, or stopping with the gateway's own words.
fetch() {
  into=$1
  shift
  status=$(curl -sS --max-time 60 -o "$into" -w '%{http_code}' "$@") ||
    stop "Cannot reach $gate. $so_far"
  [ "$status" = 200 ] || stop "$(cat "$into")"
  cat "$into"
}

# A key in an argument would be seen by everybody on this computer.
authorize() {
  printf 'header = "Authorization: Bearer %s"\n' "$1" >"$work/authorization"
}

without_key() {
  sed 's/og_[A-Za-z0-9]\{40\}//g' "$1"
}

merge() {
  present=$2
  [ -f "$present" ] || present=/dev/null
  [ -r "$present" ] || stop "Cannot read $2. Nothing was changed."
  authorize "$3"
  fetch "$4" -K "$work/authorization" -H 'Content-Type: text/plain' \
    --data-binary "@$present" "$gate/join/$1" >/dev/null
}

put() {
  { mkdir -p "$(dirname "$2")" && cat "$1" >"$2.new.$$" && mv -f "$2.new.$$" "$2"; } || stop "Cannot write $2. $so_far"
}

# Runs a program with a question, for at most 90 seconds. Its input must not be this script.
ask() {
  "$@" </dev/null >"$work/$1.said" 2>&1 &
  asking=$!
  (sleep 90 && kill "$asking" && sleep 5 && kill -9 "$asking") >/dev/null 2>&1 &
  watching=$!
  if wait "$asking"; then
    rm -f "$work/$1.said"
    echo ok
  else
    echo failed
  fi
  kill "$watching" 2>/dev/null || true
}

main
