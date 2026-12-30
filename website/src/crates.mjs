// The project as a yard of steel containers: each step holds what the one
// above it depends on. Drawn at build time as plain SVG.
const [C, S] = [Math.cos(Math.PI / 6), 0.5]
const U = 46
const at = (x, y, z) => [(x - y) * C * U, (x + y) * S * U - z * U]
const pts = a => a.map(p => at(...p).map(n => n.toFixed(1)).join()).join(' ')

const paint = {
  iron: ['#5a3022', '#3b1b10', '#2a120a', '#f7e4d8'],
  orange: ['#f79a5e', '#e8702f', '#bd4f17', '#2a120a'],
  pale: ['#fff6ef', '#f3d9c8', '#d5b09a', '#5a2410'],
  yellow: ['#ffe08a', '#ffc832', '#d99c0b', '#2a120a'],
}

function container([x, y, z, w, name, colour]) {
  const [d, h] = [1.7, 1.5]
  const [top, front, side, text] = paint[colour]
  const face = (p, fill) => `<polygon points="${pts(p)}" fill="${fill}"/>`
  let s = face([[x, y, z + h], [x + w, y, z + h], [x + w, y + d, z + h], [x, y + d, z + h]], top)
  s += face([[x, y + d, z], [x + w, y + d, z], [x + w, y + d, z + h], [x, y + d, z + h]], front)
  s += face([[x + w, y, z], [x + w, y + d, z], [x + w, y + d, z + h], [x + w, y, z + h]], side)
  const line = (a, b, c, o, width = 1.5) => `<polyline points="${pts([a, b])}" stroke="${c}" stroke-opacity="${o}" stroke-width="${width}"/>`
  // Corrugated steel: a dark groove beside a light ridge.
  for (let i = 0.2; i < w - 0.1; i += 0.2) {
    s += line([x + i, y + d, z + 0.12], [x + i, y + d, z + h - 0.12], '#1a0a05', 0.22)
    s += line([x + i + 0.05, y + d, z + 0.12], [x + i + 0.05, y + d, z + h - 0.12], '#fff', 0.13)
  }
  // Doors with their locking bars.
  s += line([x + w, y + d / 2, z + 0.08], [x + w, y + d / 2, z + h - 0.08], '#1a0a05', 0.5, 2)
  for (const j of [0.3, 0.6, 1.1, 1.4]) s += line([x + w, y + j, z + 0.1], [x + w, y + j, z + h - 0.1], '#fff', 0.35)
  s += `<polyline points="${pts([[x, y + d, z + h], [x + w, y + d, z + h], [x + w, y, z + h]])}" stroke="#fff" stroke-opacity=".5" stroke-width="2"/>`
  s += `<polyline points="${pts([[x + w, y + d, z], [x + w, y + d, z + h]])}" stroke="#fff" stroke-opacity=".3" stroke-width="2"/>`
  const [tx, ty] = at(x + w / 2, y + d, z + h / 2)
  const size = Math.min(34, (w * U * 1.5) / name.length)
  s += `<text transform="matrix(${C} ${S} 0 1 ${tx.toFixed(1)} ${ty.toFixed(1)})" y="${(size * 0.32).toFixed(1)}" font-size="${size.toFixed(1)}" fill="${text}">${name}</text>`
  return s
}

const [H, D] = [1.55, 1.85]
const yard = [
  // Hidden lower rows are left out; the visible ones cover them.
  [0, 0, 0, 3.6, '', 'iron'], [3.75, 0, 0, 3.6, '', 'iron'],
  [0, 0, H, 3.6, '', 'iron'], [3.75, 0, H, 3.6, '', 'orange'],
  [1.4, 0, 2 * H, 4.4, 'my-app', 'pale'],
  [0, D, 0, 3.6, '', 'iron'], [3.75, D, 0, 3.6, '', 'iron'],
  [0, D, H, 3.6, 'react', 'orange'], [3.75, D, H, 3.6, 'vite', 'iron'],
  [0, 2 * D, 0, 3.6, 'scheduler', 'iron'], [3.75, 2 * D, 0, 3.6, 'rollup', 'pale'],
]

export function crates() {
  const shadow = `<polygon points="${pts([[-0.3, 0, 0], [7.9, -0.4, 0], [9.6, 1.4, 0], [9.6, 6.4, 0], [1.2, 6.4, 0], [-0.3, 5.4, 0]])}" fill="#7d2a0b" opacity=".55"/>`
  // One more container on its way down from the crane.
  const load = [7.95, 3.5, 2.15, 2.9, 'esbuild', 'yellow']
  const [x, y, z, w] = load
  const hook = at(x + w / 2, y + 0.85, z + 4.1)
  const corners = [[x, y], [x + w, y], [x + w, y + 1.7], [x, y + 1.7]].map(([a, b]) => at(a, b, z + 1.5))
  const cable = corners.map(p => `<path d="M${hook.map(n => n.toFixed(1))}L${p.map(n => n.toFixed(1))}"/>`).join('')
  const drop = `<polygon points="${pts([[x, y, 0], [x + w, y, 0], [x + w, y + 1.7, 0], [x, y + 1.7, 0]])}" fill="#4a1706" opacity=".55"/>`
  const crane = `<g stroke="#2a120a" stroke-width="3" fill="none">${cable}<path d="M${hook[0].toFixed(1)} ${hook[1].toFixed(1)}V-900" stroke-width="5"/></g><circle cx="${hook[0].toFixed(1)}" cy="${hook[1].toFixed(1)}" r="9" fill="#ffc832" stroke="#2a120a" stroke-width="3"/>`
  return `<svg class="yard" viewBox="-240 -265 690 640" role="img" aria-label="A yard of stacked containers. my-app stands on react and vite, which stand on scheduler and rollup. A crane lowers esbuild into place."><g fill="none" stroke-linecap="round">${shadow}${drop}${yard.map(container).join('')}${crane}${container(load)}</g></svg>`
}
