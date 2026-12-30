// Just enough syntax colouring for the languages used in the docs.
const esc = s => s.replace(/[&<>]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' })[c])
const rules = {
  sh: /(?<c>(?<=^|\s)#.*)|(?<s>'[^']*'|"[^"]*")|(?<k>(?<=^|\| |&& )(?:hoistpm|npm|cargo|git|cd|ln|node)\b)|(?<f>(?<=\s)--?[a-zA-Z][\w-]*)|(?<v><[^>\n]+>)/gm,
  json: /(?<k>"[^"\n]*"(?=\s*:))|(?<s>"[^"\n]*")|(?<v>\b(?:true|false|null|\d+)\b)/g,
  yaml: /(?<c>(?<=^|\s)#.*)|(?<k>(?<=^[\s-]*)[\w-]+(?=:))|(?<s>'[^'\n]*'|"[^"\n]*")|(?<v>\$\{\{.*?\}\}|<[^>\n]+>)/gm,
  ini: /(?<c>^[;#].*)|(?<k>^[^=\n]+(?==))|(?<v>\$\{[^}]+\})/gm,
  text: /(?<k>^\$ .*)|(?<v>█+)/gm,
}
export function highlight(text, lang) {
  const re = rules[lang]
  if (!re) return esc(text)
  let out = ''
  let at = 0
  for (const m of text.matchAll(re)) {
    const kind = Object.entries(m.groups).find(g => g[1] !== undefined)[0]
    out += esc(text.slice(at, m.index)) + `<span class="${kind}">${esc(m[0])}</span>`
    at = m.index + m[0].length
  }
  return out + esc(text.slice(at))
}
