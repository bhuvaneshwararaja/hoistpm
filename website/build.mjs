// Markdown to a static website. usage: node build.mjs
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join, posix } from 'node:path'
import { fileURLToPath } from 'node:url'
import { Marked } from 'marked'
import { highlight } from './src/highlight.mjs'
import { home } from './src/home.mjs'

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, '..')
const out = join(here, 'dist')
const site = JSON.parse(readFileSync(join(here, 'site.json'), 'utf8'))
const repo = site.repository.replace(/\/$/, '')

const groups = [
  ['Use hoistpm', ['docs/getting-started.md', 'docs/commands.md', 'docs/configuration.md', 'docs/ci.md', 'docs/troubleshooting.md']],
  ['Trust it', ['docs/security.md', 'docs/compatibility.md', 'docs/benchmarks.md']],
  ['Improve it', ['docs/architecture.md', 'CONTRIBUTING.md', 'CHANGELOG.md', 'CODE_OF_CONDUCT.md', 'SECURITY.md']],
]
const files = groups.flatMap(g => g[1])
const urls = new Map([['README.md', 'index.html'], ...files.map(f => [f, f === 'SECURITY.md' ? 'security-policy.html' : posix.basename(f, '.md').toLowerCase().replaceAll('_', '-') + '.html'])])

const esc = s => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c])
const problems = []

/** The same anchors as on GitHub, so that links work in both places. */
function slugger() {
  const seen = new Map()
  return text => {
    const base = text.toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').trim().replace(/\s/g, '-')
    const n = seen.get(base) ?? 0
    seen.set(base, n + 1)
    return n ? `${base}-${n}` : base
  }
}

const plain = tokens => (tokens ?? []).map(t => (t.tokens ? plain(t.tokens) : t.type === 'br' ? ' ' : (t.text ?? ''))).join('')

function render(file) {
  const page = { file, url: urls.get(file), title: '', heads: [], links: [], sections: [] }
  const slug = slugger()
  const add = text => page.sections.at(-1)?.x.push(text)
  const marked = new Marked({
    renderer: {
      heading({ tokens, depth }) {
        const text = plain(tokens)
        const id = slug(text)
        if (depth === 1) page.title = text
        page.heads.push({ id, text, depth })
        page.sections.push({ id: depth === 1 ? '' : id, h: text, x: [] })
        const html = this.parser.parseInline(tokens)
        return depth === 1 ? `<h1 id="${id}">${html}</h1>\n` : `<h${depth} id="${id}">${html}<a class="anchor" href="#${id}" aria-label="Link to this section">#</a></h${depth}>\n`
      },
      paragraph({ tokens }) {
        add(plain(tokens))
        return `<p>${this.parser.parseInline(tokens)}</p>\n`
      },
      listitem(item) {
        add(plain(item.tokens))
        return `<li>${this.parser.parse(item.tokens)}</li>\n`
      },
      code({ text, lang }) {
        add(text.slice(0, 400))
        return `<div class="code"><pre tabindex="0"><code>${highlight(text, lang)}</code></pre></div>\n`
      },
      table({ header, rows, align }) {
        rows.forEach(r => add(r.map(c => plain(c.tokens)).join(' ')))
        // Wide tables of text become lists on a phone; numbers stay a table.
        const stack = header.length > 2 && !align.includes('right')
        const cell = (tag, c, i) => `<${tag}${align[i] === 'right' ? ' class="num"' : ''}${stack && tag === 'td' ? ` data-l="${esc(header[i].text || 'Status')}"` : ''}>${this.parser.parseInline(c.tokens)}</${tag}>`
        const head = header.some(c => c.text) ? `<thead><tr>${header.map((c, i) => cell('th', c, i)).join('')}</tr></thead>` : ''
        return `<div class="scroll" tabindex="0"><table${stack ? ' class="stack"' : ''}>${head}<tbody>${rows.map(r => `<tr>${r.map((c, i) => cell('td', c, i)).join('')}</tr>`).join('')}</tbody></table></div>\n`
      },
      link({ href, tokens }) {
        const html = this.parser.parseInline(tokens)
        if (/^[a-z]+:/.test(href)) return `<a href="${esc(href)}">${html}</a>`
        const [path, hash] = href.split('#')
        const target = path ? posix.join(posix.dirname(file), path) : file
        if (urls.has(target)) {
          if (hash) page.links.push([urls.get(target), hash])
          return `<a href="${target === file ? '' : urls.get(target)}${hash ? `#${hash}` : ''}">${html}</a>`
        }
        if (!existsSync(join(root, target))) problems.push(`${file}: ${href} does not exist`)
        return repo ? `<a href="${esc(`${repo}/blob/${site.branch}/${target}`)}">${html}</a>` : html
      },
      html({ text }) {
        problems.push(`${file}: raw HTML is not supported: ${text.trim().slice(0, 60)}`)
        return ''
      },
    },
  })
  page.html = marked.parse(readFileSync(join(root, file), 'utf8'))
  return page
}

const head = (title, text, url) => `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(title)}</title>
<meta name="description" content="${esc(text)}">
<meta property="og:title" content="${esc(title)}">
<meta property="og:description" content="${esc(text)}">
<meta property="og:type" content="website">
<meta name="theme-color" content="#24120d">
<link rel="icon" href="icon.svg" type="image/svg+xml">
<link rel="preload" href="fonts/zilla-slab-latin-700-normal.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="style.css">
<script src="app.js" defer></script>
</head>
<body${url === 'index.html' ? ' class="home"' : ''}>
<a class="skip" href="#main">Skip to content</a>
<header>
<a class="brand" href="index.html"><img src="icon.svg" alt="" width="30" height="30">hoistpm</a>
<nav aria-label="Main">
${[['getting-started.html', 'Docs'], ['commands.html', 'Commands'], ['security.html', 'Security'], ['benchmarks.html', 'Benchmarks'], ...(repo ? [[repo, 'GitHub']] : [])].map(([u, t]) => `<a href="${esc(u)}"${u === url ? ' aria-current="page"' : ''}>${t}</a>`).join('\n')}
</nav>
<div class="search"><input id="q" type="search" placeholder="Search the docs" aria-label="Search the docs" autocomplete="off" spellcheck="false" role="combobox" aria-expanded="false" aria-controls="hits"><kbd>/</kbd><div id="hits" role="listbox" aria-label="Search results" hidden></div></div>
</header>
`
const foot = `<footer>
<div class="cols">
<div><a class="brand" href="index.html"><img src="icon.svg" alt="" width="30" height="30">hoistpm</a><p>A fast package manager for the npm ecosystem, written in Rust. Available under the MIT license.</p></div>
%NAV%
</div>
<p class="legal">Not affiliated with or endorsed by npm, Inc. or the Rust Foundation. The fonts, Zilla Slab and Fira, are used under the <a href="fonts/LICENSE.txt">SIL Open Font License</a>.</p>
</footer>
</body>
</html>
`

const pages = files.map(render)
const byFile = new Map(pages.map(p => [p.file, p]))
const label = f => (f === 'SECURITY.md' ? 'Reporting vulnerabilities' : byFile.get(f).title)
const footer = foot.replace('%NAV%', () => groups.map(([g, fs]) => `<nav aria-label="${g}"><h2>${g}</h2>${fs.map(f => `<a href="${urls.get(f)}">${esc(label(f))}</a>`).join('')}</nav>`).join('\n'))

// Links between pages must lead to an existing heading.
const anchors = new Map(pages.map(p => [p.url, new Set(p.heads.map(h => h.id))]))
for (const p of pages) for (const [url, hash] of p.links) if (!anchors.get(url)?.has(hash)) problems.push(`${p.file}: no section #${hash} in ${url}`)

rmSync(out, { recursive: true, force: true })
mkdirSync(join(out, 'fonts'), { recursive: true })
const write = (name, text) => writeFileSync(join(out, name), text)

for (const [i, p] of pages.entries()) {
  const side = groups.map(([g, fs]) => `<h2>${g}</h2><ul>${fs.map(f => `<li><a href="${urls.get(f)}"${f === p.file ? ' aria-current="page"' : ''}>${esc(label(f))}</a></li>`).join('')}</ul>`).join('')
  const depth = p.heads.filter(h => h.depth === 2).length > 2 ? 2 : 3
  const toc = p.heads.filter(h => h.depth > 1 && h.depth <= (p.url === 'commands.html' ? 3 : depth))
  const near = [[pages[i - 1], 'Previous'], [pages[i + 1], 'Next']]
  const text = (p.sections[0].x[0] ?? p.title).replace(/\s+/g, ' ').slice(0, 200)
  write(p.url, `${head(`${label(p.file)} · hoistpm`, text, p.url)}<div class="docs">
<details class="menu"><summary>${esc(label(p.file))}</summary><nav aria-label="All pages">${side}</nav></details>
<nav class="side" aria-label="Documentation">${side}</nav>
<main id="main"><article>${p.html}</article>
<nav class="near" aria-label="Previous and next page">${near.map(([n, t]) => (n ? `<a class="${t.toLowerCase()}" href="${n.url}"><span>${t}</span>${esc(label(n.file))}</a>` : '<span></span>')).join('')}</nav>
${repo ? `<p class="edit"><a href="${esc(`${repo}/edit/${site.branch}/${p.file}`)}">Edit this page</a></p>` : ''}</main>
${toc.length > 1 ? `<nav class="toc" aria-label="On this page"><h2>On this page</h2>${toc.map(h => `<a class="d${h.depth}" href="#${h.id}">${esc(h.text)}</a>`).join('')}</nav>` : ''}
</div>
${footer}`)
}

const benchmarks = readFileSync(join(root, 'docs/benchmarks.md'), 'utf8')
write('index.html', head('hoistpm: a fast, npm-compatible package manager', 'hoistpm installs npm packages with the same result as npm, in a fraction of the time. Written in Rust.', 'index.html') + home({ benchmarks, highlight, repo }) + footer)
write('404.html', head('Page not found · hoistpm', 'This page does not exist.', '404.html') + `<main id="main" class="lost"><h1>This page is not in the registry</h1><p>The address may have changed. Search the docs above, or start from the <a href="index.html">home page</a>.</p></main>` + footer)
write('search.js', `window.HOISTPM_SEARCH = ${JSON.stringify(pages.flatMap(p => p.sections.map(s => ({ u: p.url + (s.id && `#${s.id}`), t: label(p.file), h: s.h, x: s.x.join(' ').replace(/\s+/g, ' ').slice(0, 900) }))))}\n`)
write('.nojekyll', '')
for (const f of ['style.css', 'app.js', 'icon.svg']) copyFileSync(join(here, 'src', f), join(out, f))

let licenses = ''
for (const [font, weights] of [['zilla-slab', [600, 700]], ['fira-sans', [400, 500, 600]], ['fira-mono', [400, 500]]]) {
  const from = join(here, 'node_modules/@fontsource', font)
  for (const w of weights) copyFileSync(join(from, `files/${font}-latin-${w}-normal.woff2`), join(out, `fonts/${font}-latin-${w}-normal.woff2`))
  licenses += `${font}\n\n${readFileSync(join(from, 'LICENSE'), 'utf8').trim()}\n\n\n`
}
write('fonts/LICENSE.txt', licenses)

// The home page links to sections too.
for (const [, url, hash] of readFileSync(join(out, 'index.html'), 'utf8').matchAll(/href="([a-z-]+\.html)(?:#([^"]+))?"/g)) {
  if (!existsSync(join(out, url))) problems.push(`home page: ${url} does not exist`)
  else if (hash && !anchors.get(url)?.has(hash)) problems.push(`home page: no section #${hash} in ${url}`)
}
if (problems.length) {
  console.error(problems.map(p => `error: ${p}`).join('\n'))
  process.exit(1)
}
console.log(`${pages.length + 2} pages in ${out}`)
