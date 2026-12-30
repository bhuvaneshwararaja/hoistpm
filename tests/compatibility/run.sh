#!/usr/bin/env bash
# Resolve each project with npm and hoistpm, and compare the lockfiles.
# usage: run.sh [project...]
#   NPM_BIN  directory with node and npm (>= 11)
#   EXTRA    more options for both, such as --legacy-peer-deps
set -u
here=$(cd "$(dirname "$0")" && pwd)
hoistpm=${HOISTPM:-$here/../../target/release/hoistpm}
work=${WORK:-$(mktemp -d)}
export PATH="${NPM_BIN:-$(dirname "$(command -v node)")}:$PATH"
# Never use personal registry settings or credentials here.
: > "$work/npmrc"
export NPM_CONFIG_USERCONFIG="$work/npmrc" npm_config_cache="$work/npm-cache" HOISTPM_CACHE="$work/hoistpm-cache"
# Both must see the same registry state, whatever is published meanwhile.
before=${BEFORE:-}
one() {
  p=$1
  # REUSE_NPM=1 keeps npm's lockfiles of an earlier run in the same $WORK.
  tools="npm hoistpm"
  [ -n "${REUSE_NPM:-}" ] && [ -f "$work/npm/$p/package-lock.json" ] && tools=hoistpm
  for t in $tools; do rm -rf "$work/$t/$p"; mkdir -p "$work/$t"; cp -R "$here/projects/$p" "$work/$t/$p"; done
  opts=(--package-lock-only --ignore-scripts --no-audit --no-fund ${EXTRA:-} ${before:+--before="$before"})
  ([ "$tools" = hoistpm ] && exit 0; cd "$work/npm/$p" && npm install "${opts[@]}" >"$work/npm/$p.log" 2>&1) & a=$!
  (cd "$work/hoistpm/$p" && "$hoistpm" install "${opts[@]}" >"$work/hoistpm/$p.log" 2>&1) & b=$!
  wait $a; ra=$?; wait $b; rb=$?
  if [ $ra != 0 ] || [ $rb != 0 ]; then
    if [ $ra != 0 ] && [ $rb != 0 ]; then codes=$(for t in npm hoistpm; do grep -ohE 'code E[A-Z]+' "$work/$t/$p.log" | head -1; done | sort -u)
      [ "$(echo "$codes" | wc -l)" -eq 1 ] && { echo "ok   $p: both refuse (${codes#code })"; return 0; } fi
    printf 'FAIL %s: npm exit %s, hoistpm exit %s\n%s\n' "$p" $ra $rb "$(grep -h error "$work/npm/$p.log" "$work/hoistpm/$p.log" | head -12)"; return 1
  fi
  r=$(node "$here/compare.mjs" "$work/npm/$p/package-lock.json" "$work/hoistpm/$p/package-lock.json" "${MAX:-15}")
  [ $? = 0 ] && echo "ok   $p: $r" || { echo "FAIL $p: $r"; return 1; }
}
[ $# = 0 ] && set -- $(ls "$here/projects")
pids=(); fail=0
for p in "$@"; do one "$p" & pids+=($!); done
for i in "${pids[@]}"; do wait "$i" || fail=1; done
exit $fail
