// Everything on the site can be read without this file.
{
  const $ = (s, r = document) => r.querySelector(s)
  const $$ = (s, r = document) => [...r.querySelectorAll(s)]

  // Copy buttons. Prompts and output of a session are not copied.
  for (const pre of $$('pre')) {
    const b = document.createElement('button')
    b.className = 'copy'
    b.type = 'button'
    b.textContent = 'Copy'
    b.addEventListener('click', async () => {
      const text = $('code', pre).textContent.trimEnd()
      const typed = text.split('\n').filter(l => l.startsWith('$ ')).map(l => l.slice(2))
      try {
        await navigator.clipboard.writeText(typed.length ? typed.join('\n') : text)
        b.textContent = 'Copied'
      } catch {
        b.textContent = 'Press Ctrl+C'
        getSelection().selectAllChildren($('code', pre))
      }
      setTimeout(() => (b.textContent = 'Copy'), 1500)
    })
    pre.parentElement.append(b)
  }

  // Search. The index is a script, so that it also works from a local folder.
  const input = $('#q')
  const list = $('#hits')
  let index
  let chosen = 0
  const load = () => (index ??= new Promise((ok, no) => {
    const s = document.createElement('script')
    s.src = 'search.js'
    s.onload = () => ok(window.HOISTPM_SEARCH)
    s.onerror = no
    document.head.append(s)
  }))
  const close = () => {
    list.hidden = true
    input.setAttribute('aria-expanded', 'false')
    input.removeAttribute('aria-activedescendant')
  }
  const mark = i => {
    const a = $$('a', list)
    chosen = (i + a.length) % a.length
    a.forEach((x, n) => x.setAttribute('aria-selected', n === chosen))
    a[chosen]?.scrollIntoView({ block: 'nearest' })
    if (a[chosen]) input.setAttribute('aria-activedescendant', a[chosen].id)
  }
  async function search() {
    const words = input.value.toLowerCase().split(/\s+/).filter(Boolean)
    if (!words.length) return close()
    let entries
    try { entries = await load() } catch { index = undefined; return }
    if (words.join() !== input.value.toLowerCase().split(/\s+/).filter(Boolean).join()) return
    const hits = []
    for (const e of entries) {
      const [h, t, x] = [e.h.toLowerCase(), e.t.toLowerCase(), e.x.toLowerCase()]
      let score = 0
      for (const w of words) {
        const n = (h.includes(w) ? 10 : 0) + (h.split(/[^a-z0-9-]+/).includes(w) ? 10 : 0) + (t.includes(w) ? 3 : 0) + (x.includes(w) ? 1 : 0)
        if (!n) { score = 0; break }
        score += n
      }
      if (score) hits.push([score, e])
    }
    hits.sort((a, b) => b[0] - a[0])
    list.replaceChildren(...hits.slice(0, 8).map(([, e], i) => {
      const a = document.createElement('a')
      a.id = `hit-${i}`
      a.href = e.u
      a.role = 'option'
      const at = Math.max(0, e.x.toLowerCase().indexOf(words[0]) - 30)
      const parts = [['b', e.h], ['span', e.t], ['small', (at ? '…' : '') + e.x.slice(at, at + 110)]]
      a.append(...parts.map(([tag, text]) => Object.assign(document.createElement(tag), { textContent: text })))
      a.addEventListener('click', close)
      return a
    }))
    if (!hits.length) list.replaceChildren(Object.assign(document.createElement('p'), { textContent: `Nothing found for “${input.value.trim()}”.` }))
    list.hidden = false
    input.setAttribute('aria-expanded', 'true')
    if (hits.length) mark(0)
  }
  input.addEventListener('focus', () => load().catch(() => {}))
  input.addEventListener('input', search)
  input.addEventListener('keydown', e => {
    if (e.key === 'Escape') { close(); input.blur() }
    if (list.hidden || !$('a', list)) return
    if (e.key === 'ArrowDown') { e.preventDefault(); mark(chosen + 1) }
    if (e.key === 'ArrowUp') { e.preventDefault(); mark(chosen - 1) }
    if (e.key === 'Enter') { e.preventDefault(); $$('a', list)[chosen]?.click() }
  })
  addEventListener('keydown', e => {
    if (e.key === '/' && !e.ctrlKey && !e.metaKey && !e.altKey && !e.target.closest('input, textarea, select')) { e.preventDefault(); input.focus() }
  })
  addEventListener('click', e => { if (!e.target.closest('.search')) close() })

  // Highlight the section being read in the table of contents.
  const toc = new Map($$('.toc a').map(a => [decodeURIComponent(a.hash.slice(1)), a]))
  if (toc.size) {
    const heads = [...toc.keys()].map(id => document.getElementById(id))
    const update = () => {
      const now = heads.filter(h => h.getBoundingClientRect().top < 120).at(-1) ?? heads[0]
      toc.forEach((a, id) => (id === now.id ? a.setAttribute('aria-current', 'true') : a.removeAttribute('aria-current')))
    }
    addEventListener('scroll', update, { passive: true })
    update()
  }

  // Benchmark chart on the home page.
  const race = $('#race')
  if (race) {
    const data = JSON.parse($('#bench').textContent)
    const state = { what: 'cold', project: 0 }
    const draw = () => {
      const { rows, unit } = data[state.what]
      const row = rows[state.project].values
      const max = Math.max(...row.map(v => v[1]))
      for (const [i, li] of $$('li', race).entries()) {
        const [, v, text] = row[i]
        $('i', li).style.width = `${Math.max(0.6, (v / max) * 100)}%`
        $('b', li).textContent = `${text} ${unit}`
      }
      $$('[data-what]').forEach(b => b.setAttribute('aria-pressed', b.dataset.what === state.what))
      $$('[data-project]').forEach(b => b.setAttribute('aria-pressed', +b.dataset.project === state.project))
    }
    $$('[data-what]').forEach(b => b.addEventListener('click', () => { state.what = b.dataset.what; draw() }))
    $$('[data-project]').forEach(b => b.addEventListener('click', () => { state.project = +b.dataset.project; draw() }))
  }
}
