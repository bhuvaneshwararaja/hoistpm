// A caching registry mirror, so that every tool sees the same network.
// usage: node mirror.mjs <cache-dir> [port] [latency-ms]
import http from 'node:http'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { gunzipSync, gzipSync } from 'node:zlib'
const [dir, port = '4873', latency = '20'] = process.argv.slice(2)
mkdirSync(dir, { recursive: true })
const upstream = 'https://registry.npmjs.org'
const self = `http://localhost:${port}`
const memory = new Map(), pending = new Map()
async function load(path, corgi) {
  const f = `${dir}/${createHash('sha1').update(path + corgi).digest('hex')}`
  if (existsSync(f)) return readFileSync(f)
  let r
  for (let i = 0; ; i++) {
    r = await fetch(upstream + path, { headers: { accept: corgi ? 'application/vnd.npm.install-v1+json' : '*/*' } }).catch(e => ({ status: 599, e }))
    if (r.status < 500 || i > 4) break
  }
  if (r.status !== 200) return null
  let b = Buffer.from(await r.arrayBuffer())
  if (!path.endsWith('.tgz')) b = gzipSync(b.toString().replaceAll(`${upstream}/`, `${self}/`))
  writeFileSync(f + '.tmp' + process.pid, b)
  renameSync(f + '.tmp' + process.pid, f)
  return b
}
http.createServer(async (q, s) => {
  const path = q.url.split('?')[0], tgz = path.endsWith('.tgz')
  const corgi = !tgz && (q.headers.accept ?? '').includes('install-v1')
  const k = path + corgi
  if (!memory.has(k)) {
    if (!pending.has(k)) pending.set(k, load(path, corgi).then(b => { memory.set(k, b); pending.delete(k) }))
    await pending.get(k)
  }
  const b = memory.get(k)
  await new Promise(r => setTimeout(r, +latency))
  if (!b) { s.writeHead(404, { 'content-type': 'application/json' }); return s.end('{"error":"Not found"}') }
  const etag = '"' + (b.etag ??= createHash('sha1').update(b).digest('hex')) + '"'
  const h = { etag, 'cache-control': tgz ? 'public, max-age=31557600' : 'public, max-age=300' }
  if (q.headers['if-none-match'] === etag) { s.writeHead(304, h); return s.end() }
  h['content-type'] = tgz ? 'application/octet-stream' : corgi ? 'application/vnd.npm.install-v1+json' : 'application/json'
  if (!tgz && !(q.headers['accept-encoding'] ?? '').includes('gzip')) return s.writeHead(200, h), s.end(gunzipSync(b))
  if (!tgz) h['content-encoding'] = 'gzip'
  h['content-length'] = b.length
  s.writeHead(200, h)
  s.end(b)
}).listen(+port, () => console.log(`mirror on ${self}`))
