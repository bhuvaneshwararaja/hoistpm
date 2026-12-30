#!/usr/bin/env bash
# Install npm's lockfiles with `npm ci` and `hoistpm ci`, scripts included, and
# compare every file, mode and symlink of node_modules.
# usage: files.sh [project...]    environment as for run.sh, which must have run in $WORK
set -u
here=$(cd "$(dirname "$0")" && pwd)
hoistpm=${HOISTPM:-$here/../../target/release/hoistpm}
export PATH="${NPM_BIN:-$(dirname "$(command -v node)")}:$PATH"
export NPM_CONFIG_USERCONFIG="$WORK/npmrc" npm_config_cache="$WORK/npm-cache" HOISTPM_CACHE="$WORK/hoistpm-cache"
one() {
  p=$1
  for t in npm hoistpm; do
    d=$WORK/files-$t/$p; rm -rf "$d"; mkdir -p "$WORK/files-$t"; cp -R "$WORK/npm/$p" "$d"
    tool=npm; [ $t = hoistpm ] && tool=$hoistpm
    (cd "$d" && "$tool" ci --no-audit --no-fund >"$d.log" 2>&1) || { echo "FAIL $p: $t ci"; tail -5 "$d.log"; return 1; }
    python3 -I - "$d" > "$d.list" <<'P'
import hashlib, os, sys
root = sys.argv[1]
for d, ds, fs in os.walk(root):
    ds.sort()
    for f in sorted(fs + [x for x in ds if os.path.islink(os.path.join(d, x))]):
        p = os.path.join(d, f); r = os.path.relpath(p, root)
        if 'node_modules' not in r or r == 'node_modules/.package-lock.json': continue
        if os.path.islink(p): print(r, '->', os.readlink(p)); continue
        x = 'x' if os.stat(p).st_mode & 0o100 else '-'
        print(r, x, hashlib.sha1(open(p, 'rb').read()).hexdigest())
P
  done
  if cmp -s "$WORK/files-npm/$p.list" "$WORK/files-hoistpm/$p.list"; then echo "ok   $p: $(wc -l < "$WORK/files-npm/$p.list" | tr -d ' ') files identical"
  else echo "FAIL $p: $(diff "$WORK/files-npm/$p.list" "$WORK/files-hoistpm/$p.list" | grep -c '^[<>]') differences"; diff "$WORK/files-npm/$p.list" "$WORK/files-hoistpm/$p.list" | grep '^[<>]' | cut -c1-170 | head -8; return 1; fi
}
fail=0; pids=()
for p in "$@"; do one "$p" & pids+=($!); done
for i in "${pids[@]}"; do wait "$i" || fail=1; done
exit $fail
