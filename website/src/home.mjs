import { crates } from './crates.mjs'

/** Rows of the first table after a heading of docs/benchmarks.md. */
function table(md, heading, after = '') {
  const from = md.indexOf(after, md.indexOf(`## ${heading}`))
  const lines = md.slice(from).split('\n')
  const start = lines.findIndex(l => l.startsWith('| |'))
  const rows = lines.slice(start, start + lines.slice(start).findIndex(l => !l.startsWith('|'))).map(l => l.split('|').slice(1, -1).map(c => c.trim()))
  const tools = rows[0].slice(1)
  return rows.slice(2).map(([name, ...cells]) => ({ name, values: cells.map((c, i) => [tools[i], parseFloat(c), c.split(' ')[0]]) }))
}

export function home({ benchmarks, highlight, repo }) {
  const data = {
    cold: { label: 'First install', unit: 's', rows: table(benchmarks, 'Cold install') },
    warm: { label: 'With cache and lockfile', unit: 's', rows: table(benchmarks, 'Warm install') },
    noop: { label: 'Nothing to do', unit: 's', rows: table(benchmarks, 'Nothing to do') },
    memory: { label: 'Peak memory', unit: 'MB', rows: table(benchmarks, 'Cold install', 'Peak memory') },
  }
  const first = data.cold.rows[0].values
  const max = Math.max(...first.map(v => v[1]))
  const code = (text, lang) => `<div class="code"><pre tabindex="0"><code>${highlight(text, lang)}</code></pre></div>`
  const pick = (name, items) => items.map(([v, t], i) => `<button type="button" data-${name}="${v}" aria-pressed="${!i}">${t}</button>`).join('')

  return `<main id="main">
<section class="hero">
<div>
<h1>The npm you know, rebuilt in Rust</h1>
<p>hoistpm installs the same packages into the same places as npm, in a fraction of the time. Your <code>package.json</code>, lockfile and registry stay as they are.</p>
${code('cd my-app\nhoistpm install', 'sh')}
<p class="go"><a class="button" href="getting-started.html">Get started</a>${repo ? `<a href="${repo}">View the source</a>` : '<a href="commands.html">See all commands</a>'}</p>
</div>
${crates()}
</section>

<section class="speed">
<div class="intro">
<h2>Two to four times faster than npm on a first install</h2>
<p>With a filled cache, five to fifteen times. Bun is about as fast as hoistpm and uses less memory.</p>
</div>
<div class="chart">
<div class="pick" role="group" aria-label="Measurement">${pick('what', Object.entries(data).map(([k, d]) => [k, d.label]))}</div>
<ul id="race" aria-live="polite">${first.map(([tool, v, text]) => `<li${tool === 'hoistpm' ? ' class="us"' : ''}><span>${tool}</span><div><i style="width:${Math.max(0.6, (v / max) * 100)}%"></i><b>${text} s</b></div></li>`).join('')}</ul>
<div class="pick" role="group" aria-label="Project">${pick('project', data.cold.rows.map((r, i) => [i, r.name]))}</div>
<p class="note">Median of three runs on an Apple M4 Pro that was busy with other work. Shorter is better. <a href="benchmarks.html">Method and all numbers</a></p>
</div>
<script type="application/json" id="bench">${JSON.stringify(data)}</script>
</section>

<section class="same">
<div class="intro"><h2>The same tree as npm 11, checked file by file</h2>
<p>Where a package lands in <code>node_modules</code> matters to the programs that load it. So hoistpm is compared with npm itself, on real projects.</p>
<p><a href="compatibility.html">How it is checked, and what differs</a></p></div>
<dl>
<div><dt>18 of 18</dt><dd>projects end like npm: 16 identical lockfiles, and 2 refused with the same error</dd></div>
<div><dt>40,921</dt><dd>installed files, permissions and links identical in React, Next.js and a monorepo</dd></div>
<div><dt>200,000</dt><dd>random version ranges give the same answer as npm’s semver</dd></div>
</dl>
</section>

<section class="guard">
<div class="intro"><h2>Decide what gets into your project</h2>
<p>Put the rules in a file. hoistpm enforces them on every install, before it uses a package. An organization can set rules that no project can weaken.</p>
<ul>
<li><b>Wait before trusting new releases.</b> Give others time to notice a bad one.</li>
<li><b>Approve install scripts one by one.</b> Everything else installs without running code.</li>
<li><b>Allow licenses and registries,</b> and block packages by name or version.</li>
</ul>
<p><a href="security.html#policies">Write a policy</a></p></div>
${code(`{
  "minimumReleaseAgeDays": 3,
  "scripts": "approved",
  "allowScripts": ["esbuild"],
  "licenses": {
    "allow": ["MIT", "ISC", "Apache-2.0"]
  },
  "allowedRegistries": [
    "https://registry.npmjs.org"
  ],
  "blockedPackages": [
    { "package": "event-stream@3.3.6",
      "reason": "INC-42" }
  ]
}`, 'json')}
</section>

<section class="ask">
<div class="intro"><h2>See what an upgrade breaks before you install it</h2>
<p><code>hoistpm impact</code> lists who depends on a package and who would reject the new version. <code>why</code>, <code>graph</code> and <code>--timing</code> answer the other questions that come up.</p>
<p><a href="commands.html#understanding-a-project">Commands for understanding a project</a></p></div>
${code(`$ hoistpm impact react@19
react: 1 copy installed (18.3.1)
  2 direct and 0 transitive dependents
  reached through: react, react-dom

Changing to 19.3.1 (breaking by semver):
  - no longer needs loose-envify

  rejects the root project (prod react@"^18.3.1")
  rejects react-dom@18.3.1 (peer react@"^18.3.1")`, 'text')}
</section>

<section class="status">
<div class="intro"><h2>What to know before you rely on it</h2></div>
<ul>
<li><b>Used on macOS only.</b> The automated tests also pass on Linux and Windows, but nobody has relied on it there yet.</li>
<li><b>Built from source.</b> There are no prebuilt binaries so far.</li>
<li><b>Some npm commands are missing.</b> <a href="compatibility.html#known-differences">Known differences</a> lists them.</li>
</ul>
<p class="go"><a class="button" href="contributing.html">Help improve it</a><a href="getting-started.html">Read the docs</a></p>
</section>
</main>
`
}
