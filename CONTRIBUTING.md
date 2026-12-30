# Contributing

Thank you for helping. Small fixes can go straight to a pull request. For
anything larger, open an issue first, so that nobody builds something that does
not fit.

## Where help is needed most

- **Linux and Windows.** Run the tests there and report or fix what fails.
- **Projects that install differently than with npm 11.** A `package.json` that
  shows the difference is a valuable bug report.
- **Missing commands**, listed under
  [known differences](docs/compatibility.md#known-differences).

## Set up

You need Rust 1.89 or newer, a C compiler and Node.js.

```sh
cargo build
cargo test
```

The tests start their own registry and need no network. To try your build on a
project without touching your real store:

```sh
HOISTPM_CACHE=/tmp/hoistpm-dev <path to hoistpm>/target/debug/hoistpm install
```

[Architecture](docs/architecture.md) explains how an install works and which
module does what.

## Before you open a pull request

```sh
cargo clippy --all-targets -- -D warnings
cargo test
```

If you changed how versions or trees are resolved, also compare with npm. These
need npm 11.21 (`npm install --global npm@11.21.3`) and the network:

```sh
cargo build --release
scripts/semver-diff.sh             # version ranges, random input
tests/compatibility/run.sh         # lockfiles of 18 projects
tests/compatibility/steps.sh       # after installs, removals and updates
tests/compatibility/formats.sh     # from old lockfile versions
```

If you changed speed or memory, include numbers from `benchmarks/run.mjs` from
before and after.

## Releasing

Maintainers only. Raise `version` in `Cargo.toml`, date the section in
`CHANGELOG.md`, commit, and run `cargo publish`. A published version cannot be
replaced.

## Guidelines

- **npm's behavior is the specification.** Where hoistpm differs on purpose, say so
  in [Compatibility](docs/compatibility.md).
- **Every fix comes with a test** that fails without it. Behavior users can see
  belongs in `tests/integration`, which runs the real program.
- **Treat packages, lockfiles and registry responses as hostile.** They must not
  be able to write outside the project, run code without permission or see
  credentials meant for someone else.
- **Errors say what to do next** and use npm's code if it has one, in our own words.
- **Do not copy from the npm command itself** (`lib` and `docs` in `npm/cli`). It is
  under the Artistic License 2.0. Its libraries, such as Arborist, are under the ISC
  license: name those you follow in `THIRD-PARTY-NOTICES.md`.
- **Comments explain why**, not what. Plain, short sentences.
- **New dependencies need a reason** in the pull request.
- **Documentation is part of the change.** Edit the Markdown files in `docs`; the
  website is generated from them.

Do not copy code from npm or other projects into hoistpm. Describe the behavior and
write your own.

## Commits and pull requests

Write commit messages in the imperative, "Keep the lockfile when a download
fails", and explain the reason in the body. Keep unrelated changes apart. Add a
line to the "Unreleased" part of [CHANGELOG.md](CHANGELOG.md) if users will
notice.

Contributions are licensed under the [MIT license](LICENSE). By taking part you
agree to the [code of conduct](CODE_OF_CONDUCT.md).
