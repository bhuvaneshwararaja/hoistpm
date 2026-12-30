// Compare installers. Start mirror.mjs first.
// usage: node run.mjs [--runs=3] [--tools=hoistpm,npm,pnpm,bun] [--scenarios=...] project...
import { spawnSync } from 'node:child_process'
import { appendFileSync, cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
const here = dirname(fileURLToPath(import.meta.url))
const opt = Object.fromEntries(process.argv.slice(2).filter(a => a.startsWith('--')).map(a => a.slice(2).split('=')))
const projects = process.argv.slice(2).filter(a => !a.startsWith('--'))
const work = resolve(process.env.WORK ?? 'bench-work')
const registry = process.env.REGISTRY ?? 'http://localhost:4873/'
const runs = +(opt.runs ?? 3)
const bin = { hoistpm: process.env.HOISTPM ?? join(here, '../target/release/hoistpm'), npm: 'npm', pnpm: process.env.PNPM ?? 'pnpm', bun: process.env.BUN ?? 'bun' }
const cache = t => join(work, 'cache', t)
const common = ['--ignore-scripts']
const args = {
  hoistpm: ['install', ...common, '--no-audit', '--no-fund'],
  npm: ['install', ...common, '--no-audit', '--no-fund'],
  pnpm: ['install', ...common, '--no-frozen-lockfile', `--store-dir=${cache('pnpm')}/store`, '--config.strict-peer-dependencies=false', '--config.minimum-release-age=0'],
  bun: ['install', ...common],
}
// cache, lockfile and node_modules present before the measured run
const scenarios = { cold: [0, 0, 0], 'cold+lock': [0, 1, 0], 'warm+lock': [1, 1, 0], 'no-op': [1, 1, 1] }
const pick = (opt.scenarios ?? Object.keys(scenarios).join()).split(',')
const tools = (opt.tools ?? 'hoistpm,npm,pnpm,bun').split(',')
mkdirSync(work, { recursive: true })
writeFileSync(join(work, 'npmrc'), `registry=${registry}\n`)
const env = { ...process.env, NPM_CONFIG_USERCONFIG: join(work, 'npmrc'), npm_config_registry: registry, npm_config_cache: cache('npm'), HOISTPM_CACHE: cache('hoistpm'), BUN_INSTALL_CACHE_DIR: cache('bun'), XDG_CACHE_HOME: cache('pnpm') + '/xdg', CI: '' }
delete env.CI
const mac = process.platform === 'darwin'
function measure(tool, cwd) {
  const t = process.hrtime.bigint()
  const r = spawnSync('/usr/bin/time', [mac ? '-l' : '-v', bin[tool], ...args[tool]], { cwd, env, encoding: 'utf8' })
  const ms = Number(process.hrtime.bigint() - t) / 1e6
  if (r.status !== 0) throw new Error(`${tool} failed in ${cwd}\n${r.stdout.slice(-1500)}\n${r.stderr.slice(-1500)}`)
  const rss = mac ? +r.stderr.match(/(\d+)\s+maximum resident/)[1] / 1e6 : +r.stderr.match(/Maximum resident.*: (\d+)/)[1] / 1e3
  return { ms, rss }
}
const locks = ['package-lock.json', 'pnpm-lock.yaml', 'bun.lock', 'bun.lockb']
const median = a => a.sort((x, y) => x - y)[a.length >> 1]
for (const p of projects) {
  const dirs = {}
  for (const t of tools) {
    dirs[t] = join(work, t, p)
    rmSync(dirs[t], { recursive: true, force: true })
    cpSync(existsSync(p) ? p : join(here, '../tests/compatibility/projects', p), dirs[t], { recursive: true })
    if (t === 'pnpm' && p === 'monorepo') writeFileSync(join(dirs[t], 'pnpm-workspace.yaml'), 'packages: ["packages/*", "apps/*"]\nlinkWorkspacePackages: true\n')
  }
  for (const s of pick) {
    const [c, l, m] = scenarios[s]
    const out = Object.fromEntries(tools.map(t => [t, []]))
    // Alternate between tools so that drift affects all of them.
    for (let i = 0; i < runs; i++) for (const t of tools) {
      const d = dirs[t]
      if ((c || l || m) && !existsSync(join(d, 'node_modules'))) measure(t, d)
      if (!c) rmSync(cache(t), { recursive: true, force: true })
      if (!l) locks.forEach(f => rmSync(join(d, f), { force: true }))
      if (!m) spawnSync('find', [d, '-name', 'node_modules', '-prune', '-exec', 'rm', '-rf', '{}', '+'])
      out[t].push(measure(t, d))
    }
    for (const t of tools) {
      const r = { project: p, scenario: s, tool: t, ms: Math.round(median(out[t].map(x => x.ms))), min: Math.round(Math.min(...out[t].map(x => x.ms))), max: Math.round(Math.max(...out[t].map(x => x.ms))), rss: Math.round(median(out[t].map(x => x.rss))) }
      appendFileSync(join(work, 'results.jsonl'), JSON.stringify(r) + '\n')
      console.log(`${p.padEnd(10)} ${s.padEnd(10)} ${t.padEnd(5)} ${String(r.ms).padStart(7)} ms  (${r.min}-${r.max})  ${r.rss} MB`)
    }
  }
}
