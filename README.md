# hoistpm

A fast package manager for the npm ecosystem, written in Rust.

hoistpm works on existing npm projects without changes. It uses the same registry,
`package.json`, `package-lock.json`, `.npmrc` and `node_modules` layout, so you
can switch between npm and hoistpm whenever you like.

```sh
cd my-app
hoistpm install
```

## Why hoistpm

**It is fast.** Installs with a filled cache take a fifth to a fifteenth of
npm's time, cold installs a quarter to a half, with less than half the memory.
Bun is about as fast. All numbers, and how they were measured, are in
[Benchmarks](docs/benchmarks.md).

| Median seconds | hoistpm | npm | pnpm | Bun |
|---|---:|---:|---:|---:|
| Angular, no cache | 7.11 | 24.2 | 15.2 | 7.25 |
| Angular, cache and lockfile | 1.24 | 12.0 | 7.35 | 1.37 |

**It installs what npm installs.** Lockfiles for 18 real projects are compared
with npm 11 field by field, and installed files byte by byte. See
[Compatibility](docs/compatibility.md).

**It helps you control what you install.** Block packages and licenses, wait a few
days before using new releases, approve install scripts one by one, and enforce
it all for a whole organization. See [Security](docs/security.md).

## Status

hoistpm is new. Know this before you rely on it:

- It is tested on **macOS only**. The Linux and Windows code compiles, but has
  not been run yet.
- Some npm commands are missing, such as `link` and `unpublish`, and so is
  signature verification. See the
  [known differences](docs/compatibility.md#known-differences).
- `publish`, `login` and `dist-tag` are tested against a mock registry, not yet
  against npmjs.org.

## Install

Build it from source with [Rust](https://rustup.rs) 1.89 or newer:

```sh
git clone https://github.com/bhuvaneshwararaja/hoistpm.git hoistpm
cd hoistpm
cargo install --locked --path crates/hoistpm
```

Node.js is needed only to run scripts.

## Commands

| | |
|---|---|
| Dependencies | `install`, `ci`, `uninstall`, `update`, `dedupe`, `prune`, `rebuild` |
| Running | `run`, `test`, `start`, `stop`, `restart`, `exec`, `init` |
| Understanding | `ls`, `why`, `impact`, `graph`, `outdated`, `view`, `workspaces`, `fund` |
| Security | `audit`, `audit fix`, `licenses`, `sbom`, `policy`, `approve-scripts` |
| Publishing | `version`, `pack`, `publish`, `dist-tag`, `login`, `logout`, `whoami` |
| Maintenance | `cache`, `config`, `ping`, `root`, `prefix` |

npm's options work as usual. A few things npm does not have:

```sh
hoistpm impact react@19          # who accepts the new version, who does not
hoistpm graph --format=mermaid   # or dot, json
hoistpm install --timing         # where the time went
hoistpm policy                   # check the lockfile against your rules
```

## Documentation

| | |
|---|---|
| [Getting started](docs/getting-started.md) | Install hoistpm and try it on a project |
| [Commands](docs/commands.md) | Every command and its main options |
| [Configuration](docs/configuration.md) | `.npmrc`, private registries, proxies |
| [Security](docs/security.md) | Policies, script approval, SBOMs |
| [Continuous integration](docs/ci.md) | Build servers and containers |
| [Troubleshooting](docs/troubleshooting.md) | Error codes and what to do |
| [Compatibility](docs/compatibility.md) | What matches npm, and what does not |
| [Benchmarks](docs/benchmarks.md) | Results and method |
| [Architecture](docs/architecture.md) | How the code works |

The same pages are available as a website: see [`website`](website/README.md).

## Contributing

Bug reports, fixes and test results from Linux and Windows are welcome. Start
with [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities
[privately](SECURITY.md).

## Credits and license

The resolver implements the algorithm of
[Arborist](https://github.com/npm/cli/tree/latest/workspaces/arborist), npm's
dependency tree library, which is licensed under the Artistic License 2.0.

hoistpm is available under the [MIT license](LICENSE). It is not affiliated with or
endorsed by npm, Inc. or the Rust Foundation.
