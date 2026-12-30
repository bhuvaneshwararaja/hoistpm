// Version 1 lockfiles lack most metadata. npm fills in only part of it when it
// upgrades one, hoistpm all of it. Accept extra fields when npm itself writes the
// same value for the same project from a newer lockfile.
// usage: node superset.mjs <npm lock> <hoistpm lock> <npm reference lock>
import { readFileSync } from 'node:fs'
import { isDeepStrictEqual as same } from 'node:util'
const [npm, hoistpm, ref] = process.argv.slice(2).map(f => JSON.parse(readFileSync(f, 'utf8')))
const bad = []
let extra = 0
for (const k of new Set([...Object.keys(npm.packages), ...Object.keys(hoistpm.packages)])) {
  const [a, b] = [npm.packages[k], hoistpm.packages[k]]
  if (!a || !b) { bad.push(`${k}: only in ${a ? 'npm' : 'hoistpm'}`); continue }
  for (const f of new Set([...Object.keys(a), ...Object.keys(b)])) {
    if (same(a[f], b[f])) continue
    if (!(f in a) && same(b[f], ref.packages[k]?.[f])) extra++
    else bad.push(`${k}: ${f}: ${JSON.stringify(a[f])} -> ${JSON.stringify(b[f])}`)
  }
}
for (const f of ['name', 'version', 'lockfileVersion', 'requires']) if (!same(npm[f], hoistpm[f])) bad.push(f)
bad.slice(0, 10).forEach(x => console.log('  ~ ' + x))
console.log(`${Object.keys(npm.packages).length} entries, ${extra} fields that npm leaves out, ${bad.length} differences`)
process.exit(bad.length ? 1 : 0)
