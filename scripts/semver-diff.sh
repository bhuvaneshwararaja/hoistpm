#!/usr/bin/env bash
# Differential test: rnpm-semver against the `semver` module bundled with npm.
set -euo pipefail
cd "$(dirname "$0")/.."
# npm 11's semver is the reference; older ones treat `<0.0.0-0` differently.
if [ -z "${SEMVER:-}" ]; then
  SEMVER=$({ ls -d "$(npm root -g)/npm/node_modules/semver" "$HOME"/.nvm/versions/node/*/lib/node_modules/npm/node_modules/semver 2>/dev/null || true; } |
    while read -r d; do echo "$(sed -n 's/.*"version": "\(.*\)".*/\1/p' "$d/package.json" | head -1) $d"; done | sort -V | tail -1 | cut -d' ' -f2)
fi
echo "reference: $SEMVER"
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
cat > "$W/gen.js" <<'J'
const semver = require(process.argv[2]), fs = require('fs')
let s = +process.argv[5] // mulberry32
const rnd = n => { s = (s + 0x6D2B79F5) | 0; let t = Math.imul(s ^ (s >>> 15), 1 | s); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) % n }
const pick = a => a[rnd(a.length)]
const n = () => pick([0, 0, 1, 1, 2, 3, 10])
const pre = () => pick(['', '', '', '', '-0', '-beta', '-beta.1', '-alpha.2', '-rc.10', 'beta', '-1.x'])
const ver = () => `${pick(['', '', '', 'v', '='])}${n()}.${n()}.${n()}${pre()}${pick(['', '', '', '+b1'])}`
const x = () => pick([n, n, n, () => pick(['x', 'X', '*'])])()
const part = () => pick([() => `${x()}`, () => `${x()}.${x()}`, () => `${x()}.${x()}.${x()}`, ver, ver, ver])()
const cmp = () => pick(['', '', '^', '^', '~', '~>', '>', '>=', '<', '<=', '=', '^ ', '>= ', '~ ', '< ']) + part()
const set = () => pick([cmp, cmp, () => `${cmp()} ${cmp()}`, () => `${part()} - ${part()}`, () => pick(['', '*', 'latest', 'foo 1.2', '1.2.3 foo', '>=', 'x'])])()
const range = () => pick([set, set, set, () => `${set()} || ${set()}`, () => `${set()}||${set()}`])()
const inp = [], exp = [], N = +process.argv[4]
for (let i = 0; i < N; i++) {
  const op = pick(['sat', 'sat', 'satpre', 'valid', 'int', 'cmp']); let a, b, r
  if (op === 'sat') { a = ver(); b = range(); r = semver.satisfies(a, b, { loose: true }) }
  if (op === 'satpre') { a = ver().replace(/^[v=]/, ''); b = range(); if (!semver.valid(a)) a = '1.0.0'; r = semver.satisfies(a, b, { includePrerelease: true }) }
  if (op === 'valid') { a = range(); b = ''; r = semver.validRange(a, true) !== null }
  if (op === 'int') { a = range(); b = range(); try { r = semver.intersects(a, b, { loose: true }) } catch { r = 'err' } }
  if (op === 'cmp') { a = ver(); b = ver(); r = semver.compare(a, b, true) }
  inp.push(`${op}\t${a}\t${b}`); exp.push(String(r))
}
fs.writeFileSync(process.argv[3] + '/in', inp.join('\n') + '\n'); fs.writeFileSync(process.argv[3] + '/exp', exp.join('\n') + '\n')
J
N="${1:-50000}"; SHARDS=4 # shards are independent and run in parallel
cargo build -q -p rnpm-semver --example oracle
for i in $(seq $SHARDS); do (
  mkdir "$W/$i"; node "$W/gen.js" "$SEMVER" "$W/$i" "$N" "$((i * 7919 + ${SEED:-0}))"
  target/debug/examples/oracle < "$W/$i/in" > "$W/$i/out"
  paste -d'|' "$W/$i/in" "$W/$i/exp" "$W/$i/out" | awk -F'|' '$(NF-1)!=$NF' > "$W/$i/bad"
) & done; wait
cat "$W"/*/bad > "$W/bad"
if [ -s "$W/bad" ]; then echo "MISMATCH (op, a, b | npm | rnpm): $(wc -l < "$W/bad")"; sed -n 1,25p "$W/bad"; exit 1; fi
echo "semver: $((N * SHARDS)) random cases identical to npm's semver"
