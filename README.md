# hoistpm

[![crates.io](https://img.shields.io/crates/v/hoistpm.svg)](https://crates.io/crates/hoistpm)
[![CI](https://github.com/bhuvaneshwararaja/hoistpm/actions/workflows/ci.yml/badge.svg)](https://github.com/bhuvaneshwararaja/hoistpm/actions/workflows/ci.yml)

A fast, npm-compatible package manager for Node.js projects, written in Rust.

hoistpm works on existing npm projects without changes. It uses the same
registry, `package.json`, `package-lock.json`, `.npmrc` and `node_modules`
layout, so you can switch between npm and hoistpm whenever you like.

**[Website](https://bhuvaneshwararaja.github.io/hoistpm/)** ·
**[Getting started](https://bhuvaneshwararaja.github.io/hoistpm/getting-started.html)** ·
**[Commands](https://bhuvaneshwararaja.github.io/hoistpm/commands.html)** ·
**[Changelog](https://github.com/bhuvaneshwararaja/hoistpm/blob/main/CHANGELOG.md)**

## Install

With [Rust](https://rustup.rs) 1.89 or newer and a C compiler:

```sh
cargo install --locked hoistpm
```

Then use it where you would use npm:

```sh
cd my-app
hoistpm install
hoistpm run build
```

Node.js is needed to run scripts, not to install packages.

## Why hoistpm

**It is fast.** With a filled cache it installs 5 to 15 times faster than npm,
and without one 2 to 4 times, using less than half the memory. Bun is about as
fast and uses less memory still.
[All numbers and the method](https://bhuvaneshwararaja.github.io/hoistpm/benchmarks.html)

| Median seconds | hoistpm | npm | pnpm | Bun |
|---|---:|---:|---:|---:|
| Angular, no cache | 7.11 | 24.2 | 15.2 | 7.25 |
| Angular, cache and lockfile | 1.24 | 12.0 | 7.35 | 1.37 |

**It installs what npm installs.** Lockfiles for 18 real projects are compared
with those of npm 11 field by field, and installed files byte by byte.
[How it is checked, and what differs](https://bhuvaneshwararaja.github.io/hoistpm/compatibility.html)

**It helps you control what you install.** Block packages and licenses, wait a
few days before using new releases, approve install scripts one by one, and
enforce it all for a whole organization.
[Security](https://bhuvaneshwararaja.github.io/hoistpm/security.html)

**It answers questions npm does not.** For example, what a new major version
would break:

```text
$ hoistpm impact react@19
react: 1 copy installed (18.3.1)
  2 direct and 0 transitive dependents
  reached through: react, react-dom

Changing to 19.3.1 (breaking by semver):
  - no longer needs loose-envify

  rejects the root project (prod react@"^18.3.1")
  rejects react-dom@18.3.1 (peer react@"^18.3.1")

Imported in 1 of your files:
  src/app.jsx:1  createFactory, useState

You use 1 export that 19.3.1 no longer has:
  createFactory  in src/app.jsx:1
```

There is more:

- `hoistpm check` finds imports that are missing from `package.json`, unmet peer
  dependencies, and libraries that get a different React than your app.
- `hoistpm predict` finds out whether your lockfile installs on Linux, Alpine,
  macOS and Windows, without leaving your computer.
- `hoistpm compare pnpm` shows what would break if you moved to pnpm, npm or Bun.
- `hoistpm bench` times the package managers you have on your own project.
- `hoistpm disk` shows what `node_modules` folders and caches take up.

## Commands

| For | Commands |
|---|---|
| Dependencies | `install`, `ci`, `uninstall`, `update`, `dedupe`, `prune`, `rebuild` |
| Running code | `run`, `test`, `start`, `stop`, `restart`, `exec`, `init` |
| Understanding a project | `ls`, `why`, `check`, `impact`, `predict`, `graph`, `outdated`, `view`, `workspaces`, `fund` |
| Comparing and measuring | `compare`, `bench`, `disk` |
| Security | `audit`, `audit fix`, `licenses`, `sbom`, `policy`, `approve-scripts` |
| Publishing | `version`, `pack`, `publish`, `dist-tag`, `login`, `logout`, `whoami` |
| Maintenance | `cache`, `config`, `ping`, `root`, `prefix` |

npm's options work as usual, on the command line and in `.npmrc`. See
[Commands](https://bhuvaneshwararaja.github.io/hoistpm/commands.html) and
[Configuration](https://bhuvaneshwararaja.github.io/hoistpm/configuration.html).

## Status

hoistpm is new. Know this before you rely on it:

- The automated tests run on macOS, Linux and Windows, but it has been used and
  measured on **macOS only**.
- Some npm commands are missing, such as `link` and `unpublish`, and so is
  signature verification. See the
  [known differences](https://bhuvaneshwararaja.github.io/hoistpm/compatibility.html#known-differences).
- `publish`, `login` and `dist-tag` are tested against a mock registry, not yet
  against npmjs.org.
- The crate is a command, not a library. Nothing in it is meant to be imported.

## Contributing

Bug reports, fixes and results from Linux and Windows are welcome. Start with
[CONTRIBUTING.md](https://github.com/bhuvaneshwararaja/hoistpm/blob/main/CONTRIBUTING.md)
and [Architecture](https://bhuvaneshwararaja.github.io/hoistpm/architecture.html).
Report vulnerabilities
[privately](https://github.com/bhuvaneshwararaja/hoistpm/blob/main/SECURITY.md).

## Credits and license

The resolver follows the algorithm of
[Arborist](https://github.com/npm/cli/tree/latest/workspaces/arborist), npm's
dependency tree library, and other parts follow npm's smaller libraries. They
are available under the ISC license; see
[THIRD-PARTY-NOTICES.md](https://github.com/bhuvaneshwararaja/hoistpm/blob/main/THIRD-PARTY-NOTICES.md).

hoistpm is available under the
[MIT license](https://github.com/bhuvaneshwararaja/hoistpm/blob/main/LICENSE). It
is not affiliated with or endorsed by npm, Inc. or the Rust Foundation.
