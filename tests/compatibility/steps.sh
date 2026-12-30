#!/usr/bin/env bash
# Change existing projects step by step with npm and hoistpm, comparing both
# package.json and the lockfile after every step.
# usage: steps.sh [case...]    environment as for run.sh
set -u
here=$(cd "$(dirname "$0")" && pwd)
hoistpm=${HOISTPM:-$here/../../target/release/hoistpm}
work=${WORK:-$(mktemp -d)}; mkdir -p "$work"
export PATH="${NPM_BIN:-$(dirname "$(command -v node)")}:$PATH"
: > "$work/npmrc"
export NPM_CONFIG_USERCONFIG="$work/npmrc" npm_config_cache="$work/npm-cache" HOISTPM_CACHE="$work/hoistpm-cache"
steps() {
  case $1 in
    react) printf '%s\n' 'install axios@1.6.0' 'uninstall eslint eslint-plugin-react-hooks' 'update axios' 'install -D jest@29' 'install react@19 react-dom@19 --force' ;;
    next) printf '%s\n' 'install swr zod@3' 'uninstall eslint-config-next' 'install -D eslint-config-next@14' 'update' ;;
    webpack-jest) printf '%s\n' 'install -E chalk@4' 'uninstall webpack-dev-server' 'install debug@2' 'dedupe' 'uninstall debug' ;;
    monorepo) printf '%s\n' 'install zod@3 -w web' 'uninstall chalk -w legacy' 'install -D prettier' 'install react@18 -w legacy --force' ;;
    nest) printf '%s\n' 'install @nestjs/config@3' 'install ansi-styles@3' 'uninstall typeorm @nestjs/typeorm' 'update rxjs' ;;
    overrides) printf '%s\n' 'install debug@4.3.4' 'uninstall mocha' 'install mocha@9' ;;
  esac
}
one() {
  p=$1; bad=0; n=0
  for t in npm hoistpm; do rm -rf "$work/steps-$t/$p"; mkdir -p "$work/steps-$t"; cp -R "$here/projects/$p" "$work/steps-$t/$p"; done
  opts=(--package-lock-only --ignore-scripts --no-audit --no-fund)
  # Both start from npm's lockfile.
  (cd "$work/steps-npm/$p" && npm install "${opts[@]}" >/dev/null 2>&1)
  cp "$work/steps-npm/$p/package-lock.json" "$work/steps-hoistpm/$p/"
  while read -r s; do
    n=$((n + 1))
    (cd "$work/steps-npm/$p" && npm $s "${opts[@]}" >"$work/steps-npm/$p.log" 2>&1 </dev/null); a=$?
    (cd "$work/steps-hoistpm/$p" && "$hoistpm" $s "${opts[@]}" >"$work/steps-hoistpm/$p.log" 2>&1 </dev/null); b=$?
    r=$(node "$here/compare.mjs" "$work/steps-npm/$p/package-lock.json" "$work/steps-hoistpm/$p/package-lock.json" "${MAX:-10}") && l=0 || l=1
    d=$(diff -r -x package-lock.json "$work/steps-npm/$p" "$work/steps-hoistpm/$p") && m=0 || m=1
    if [ $a = $b ] && [ $l = 0 ] && [ $m = 0 ]; then echo "ok   $p $n: $s ($r)"; continue; fi
    printf 'FAIL %s %s: %s (exit npm %s, hoistpm %s)\n%s\n%s\n' "$p" $n "$s" $a $b "$r" "$d"; bad=1
    [ $b != 0 ] && grep error "$work/steps-hoistpm/$p.log" | head -6
    # Continue from npm's state so that one difference is reported once.
    rm -rf "$work/steps-hoistpm/$p"; cp -R "$work/steps-npm/$p" "$work/steps-hoistpm/$p"
  done < <(steps "$p")
  return $bad
}
[ $# = 0 ] && set -- react next webpack-jest monorepo nest overrides
pids=(); fail=0
for p in "$@"; do one "$p" > "$work/steps-$p.out" 2>&1 & pids+=($!); done
for i in "${pids[@]}"; do wait "$i" || fail=1; done
for p in "$@"; do cat "$work/steps-$p.out"; done
exit $fail
