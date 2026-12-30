// Compare two package-lock.json files entry by entry.
// usage: node compare.mjs npm-lock hoistpm-lock [max]
import { readFileSync } from 'node:fs'
const [a, b] = process.argv.slice(2, 4).map(f => JSON.parse(readFileSync(f, 'utf8')))
const max = +(process.argv[4] ?? 15)
const ignore = new Set()
const canon = v => v && typeof v === 'object' && !Array.isArray(v)
  ? Object.fromEntries(Object.keys(v).sort().map(k => [k, canon(v[k])])) : v
const out = []
const keys = [...new Set([...Object.keys(a.packages), ...Object.keys(b.packages)])].sort()
let same = 0
for (const k of keys) {
  const [x, y] = [a.packages[k], b.packages[k]]
  if (!x) { out.push(`+ ${k} ${y.version ?? ''} (only hoistpm)`); continue }
  if (!y) { out.push(`- ${k} ${x.version ?? ''} (only npm)`); continue }
  const d = [...new Set([...Object.keys(x), ...Object.keys(y)])].filter(f => !ignore.has(f)
    && JSON.stringify(canon(x[f])) !== JSON.stringify(canon(y[f])))
  if (d.length) out.push(`~ ${k}: ` + d.map(f => `${f}: ${JSON.stringify(x[f])} -> ${JSON.stringify(y[f])}`).join('; ').slice(0, 300))
  else same++
}
const order = JSON.stringify(Object.keys(a.packages)) === JSON.stringify(Object.keys(b.packages))
console.log(`${same}/${keys.length} entries identical${order ? '' : ', order differs'}`)
out.slice(0, max).forEach(l => console.log('  ' + l))
if (out.length > max) console.log(`  ... ${out.length - max} more`)
process.exit(out.length || !order ? 1 : 0)
