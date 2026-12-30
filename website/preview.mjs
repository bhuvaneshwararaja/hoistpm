// A small static server for looking at dist/ locally.
import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
const root = fileURLToPath(new URL('dist', import.meta.url))
const port = +(process.env.PORT ?? 8080)
const types = { '.html': 'text/html; charset=utf-8', '.css': 'text/css', '.js': 'text/javascript', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.txt': 'text/plain; charset=utf-8' }
createServer(async (q, s) => {
  try {
    const path = normalize(decodeURIComponent(new URL(q.url, 'http://x').pathname))
    const file = join(root, path.endsWith('/') ? path + 'index.html' : path)
    const body = await readFile(file)
    s.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream' }).end(body)
  } catch {
    s.writeHead(404, { 'content-type': types['.html'] }).end(await readFile(join(root, '404.html')))
  }
}).listen(port, '127.0.0.1', () => console.log(`http://localhost:${port}`))
