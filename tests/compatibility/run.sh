#!/usr/bin/env bash
# Resolve each project with npm and rnpm, and compare the lockfiles.
# usage: run.sh [project...]
#   NPM_BIN  directory with node and npm (>= 11)
#   EXTRA    more options for both, such as --legacy-peer-deps
set -u
here=$(cd "$(dirname "$0")" && pwd)
rnpm=${RNPM:-$here/../../target/release/rnpm}
work=${WORK:-$(mktemp -d)}
export PATH="${NPM_BIN:-$(dirname "$(command -v node)")}:$PATH"
# Never use personal registry settings or credentials here.
: > "$work/npmrc"
export NPM_CONFIG_USERCONFIG="$work/npmrc" npm_config_cache="$work/npm-cache" RNPM_CACHE="$work/rnpm-cache"
# Both must see the same registry state, whatever is published meanwhile.
before=${BEFORE:-}
one() {
  p=$1
  # REUSE_NPM=1 keeps npm's lockfiles of an earlier run in the same $WORK.
  tools="npm rnpm"
  [ -n "${REUSE_NPM:-}" ] && [ -f "$work/npm/$p/package-lock.json" ] && tools=rnpm
  for t in $tools; do rm -rf "$work/$t/$p"; mkdir -p "$work/$t"; cp -R "$here/projects/$p" "$work/$t/$p"; done
  opts=(--package-lock-only --ignore-scripts --no-audit --no-fund ${EXTRA:-} ${before:+--before="$before"})
  ([ "$tools" = rnpm ] && exit 0; cd "$work/npm/$p" && npm install "${opts[@]}" >"$work/npm/$p.log" 2>&1) & a=$!
  (cd "$work/rnpm/$p" && "$rnpm" install "${opts[@]}" >"$work/rnpm/$p.log" 2>&1) & b=$!
  wait $a; ra=$?; wait $b; rb=$?
  if [ $ra != 0 ] || [ $rb != 0 ]; then
    if [ $ra != 0 ] && [ $rb != 0 ]; then codes=$(for t in npm rnpm; do grep -ohE 'code E[A-Z]+' "$work/$t/$p.log" | head -1; done | sort -u)
      [ "$(echo "$codes" | wc -l)" -eq 1 ] && { echo "ok   $p: both refuse (${codes#code })"; return 0; } fi
    printf 'FAIL %s: npm exit %s, rnpm exit %s\n%s\n' "$p" $ra $rb "$(grep -h error "$work/npm/$p.log" "$work/rnpm/$p.log" | head -12)"; return 1
  fi
  r=$(node "$here/compare.mjs" "$work/npm/$p/package-lock.json" "$work/rnpm/$p/package-lock.json" "${MAX:-15}")
  [ $? = 0 ] && echo "ok   $p: $r" || { echo "FAIL $p: $r"; return 1; }
}
[ $# = 0 ] && set -- $(ls "$here/projects")
pids=(); fail=0
for p in "$@"; do one "$p" & pids+=($!); done
for i in "${pids[@]}"; do wait "$i" || fail=1; done
exit $fail
