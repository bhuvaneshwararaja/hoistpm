#!/usr/bin/env bash
# Start from version 1 and 2 lockfiles, add a package with npm and hoistpm, and
# compare the complete files. For version 1, see superset.mjs.
# usage: formats.sh [project...]    environment as for run.sh
set -u
here=$(cd "$(dirname "$0")" && pwd)
hoistpm=${HOISTPM:-$here/../../target/release/hoistpm}
work=${WORK:-$(mktemp -d)}; mkdir -p "$work"
export PATH="${NPM_BIN:-$(dirname "$(command -v node)")}:$PATH"
: > "$work/npmrc"
export NPM_CONFIG_USERCONFIG="$work/npmrc" npm_config_cache="$work/npm-cache" HOISTPM_CACHE="$work/hoistpm-cache"
one() {
  p=$1 v=$2; d=$work/formats/$p-v$v; rm -rf "$d"; mkdir -p "$d"
  opts=(--package-lock-only --ignore-scripts --no-audit --no-fund)
  cp -R "$here/projects/$p" "$d/npm"
  (cd "$d/npm" && npm install "${opts[@]}" --lockfile-version="$v" >/dev/null 2>&1) || { echo "FAIL $p v$v: setup"; return 1; }
  cp -R "$d/npm" "$d/hoistpm"
  (cd "$d/npm" && npm install zod@3 "${opts[@]}" >"$d/npm.log" 2>&1) || { echo "FAIL $p v$v: npm"; return 1; }
  (cd "$d/hoistpm" && "$hoistpm" install zod@3 "${opts[@]}" >"$d/hoistpm.log" 2>&1) || { echo "FAIL $p v$v: hoistpm"; tail -4 "$d/hoistpm.log"; return 1; }
  if cmp -s "$d/npm/package-lock.json" "$d/hoistpm/package-lock.json"; then echo "ok   $p v$v: byte-identical"; return 0; fi
  if [ "$v" = 1 ] && out=$(node "$here/superset.mjs" "$d/npm/package-lock.json" "$d/hoistpm/package-lock.json" "$work/formats/$p-v2/npm/package-lock.json"); then
    echo "ok   $p v1: $out"; return 0
  fi
  echo "FAIL $p v$v: $(node "$here/compare.mjs" "$d/npm/package-lock.json" "$d/hoistpm/package-lock.json" 6)"
  diff "$d/npm/package-lock.json" "$d/hoistpm/package-lock.json" | head -12; return 1
}
[ $# = 0 ] && set -- overrides react monorepo
pids=(); fail=0
# Version 2 first: its result is the reference for version 1.
both() { local r=0; one "$1" 2 || r=1; one "$1" 1 || r=1; return $r; }
for p in "$@"; do both "$p" & pids+=($!); done
for i in "${pids[@]}"; do wait "$i" || fail=1; done
exit $fail
