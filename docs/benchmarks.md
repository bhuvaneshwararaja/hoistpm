# Benchmarks

To measure your own project, run [`hoistpm bench`](commands.md#hoistpm-bench).

Measured on 30 December 2026 with hoistpm 0.1.0, npm 11.12.1, pnpm 10.26.0 and
Bun 1.5.0. Median of three runs, with the fastest and slowest in parentheses.

## Against the targets

| Target | Result | |
|---|---|---|
| Cold install 2–3x faster than npm | 1.9x to 4.4x | Next.js, at 1.9x, just misses |
| Warm install 3–5x faster than npm | 5.5x to 15x | met |
| Startup below 50 ms | about 5 ms | met |
| Memory 50% below npm, cold install | 51% to 83% lower | met |

hoistpm is faster than npm and pnpm in every measurement. **It is not faster than
Bun overall:** cold installs are level, each of the two wins some of the other
measurements, and Bun uses less memory in every one.

## Cold install

No cache, lockfile or `node_modules`. Seconds:

| | hoistpm | npm | pnpm | Bun |
|---|---:|---:|---:|---:|
| React + Vite | 2.04 (2.02–2.23) | 9.08 (8.30–9.23) | 5.56 (4.69–5.58) | 2.09 (1.37–2.13) |
| Next.js | 7.01 (6.65–7.06) | 13.2 (12.5–13.5) | 22.1 (19.7–22.3) | 6.57 (6.41–6.74) |
| Angular | 7.11 (6.97–7.13) | 24.2 (21.6–24.3) | 15.2 (15.0–17.5) | 7.25 (6.04–8.09) |
| Monorepo | 6.10 (5.93–6.17) | 13.2 (12.4–13.9) | 21.9 (21.4–22.4) | 6.34 (5.50–6.39) |

Peak memory in MB:

| | hoistpm | npm | pnpm | Bun |
|---|---:|---:|---:|---:|
| React + Vite | 263 | 1077 | 1545 | 194 |
| Next.js | 417 | 848 | 1897 | 262 |
| Angular | 236 | 1369 | 1650 | 184 |
| Monorepo | 363 | 854 | 1796 | 253 |

## Warm install

Cache and lockfile present, `node_modules` deleted. Seconds:

| | hoistpm | npm | pnpm | Bun |
|---|---:|---:|---:|---:|
| React + Vite | 0.48 (0.30–0.55) | 2.63 (2.36–3.32) | 2.34 (2.16–2.34) | 0.20 (0.18–0.21) |
| Next.js | 0.51 (0.47–0.83) | 7.47 (7.14–8.19) | 5.46 (4.91–5.84) | 0.47 (0.44–0.94) |
| Angular | 1.24 (1.15–1.48) | 12.0 (11.2–12.5) | 7.35 (6.70–7.36) | 1.37 (1.28–1.70) |
| Monorepo | 0.47 (0.43–0.54) | 7.23 (6.93–7.26) | 6.22 (5.70–6.42) | 0.58 (0.54–0.64) |

## Nothing to do

Everything is up to date. Seconds:

| | hoistpm | npm | pnpm | Bun |
|---|---:|---:|---:|---:|
| React + Vite | 0.04 (0.02–0.15) | 0.41 (0.40–1.09) | 0.26 (0.26–0.29) | 0.07 (0.04–0.10) |
| Next.js | 0.02 (0.02–0.06) | 1.06 (0.67–1.14) | 0.28 (0.26–0.29) | 0.08 (0.08–0.14) |
| Angular | 0.06 (0.04–0.06) | 1.29 (1.07–1.84) | 0.52 (0.42–0.60) | 0.29 (0.17–0.35) |
| Monorepo | 0.04 (0.04–0.06) | 1.23 (0.73–1.62) | 0.27 (0.26–0.28) | 0.02 (0.02–0.03) |

## How to read these numbers

- **The machine was not quiet.** It is an Apple M4 Pro (14 cores, 24 GB) with an
  antivirus that scans every file written, and other programs kept the load
  average between 25 and 50. Installing is mostly writing files, so every tool is
  slower here than on a clean machine. Tools took turns within each round, so
  that changes in load affect them all. Differences under about 20%, which
  includes the cold installs of hoistpm and Bun, are noise.
- **The registry is a local mirror** that adds 20 ms to each response
  (`benchmarks/mirror.mjs`). It removes the variation of the internet, and also
  its bandwidth limit: on a slow connection, download time dominates and the
  tools move closer together.
- **Install scripts are off**, since they take the same time with every tool.
- The tools do different work. npm and hoistpm produce the same tree. pnpm and Bun
  resolve differently, and pnpm links packages in its own layout.
- Memory is the peak resident size reported by `/usr/bin/time`.
- Only macOS with APFS was measured. There hoistpm clones a whole package with one
  system call. Expect smaller gains on Linux without reflinks, and on Windows.

## Run it yourself

```sh
cargo build --release
node benchmarks/mirror.mjs <mirror dir> 4873 20 &
cd benchmarks
WORK=<work dir> node run.mjs react next angular monorepo
```

The first run fills the mirror from the npm registry, so ignore its numbers.
`BUN` and `PNPM` can point at specific binaries, and `--runs`, `--tools` and
`--scenarios` select what to measure.
