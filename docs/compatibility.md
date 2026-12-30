# npm compatibility

hoistpm uses npm's registry, `package.json`, `package-lock.json`, `.npmrc` and
`node_modules` layout unchanged. You can switch between npm and hoistpm in the same
project at any time.

## How it is checked

- `scripts/semver-diff.sh` compares version semantics with npm's `semver`
  package on random input.
- `tests/compatibility/run.sh` resolves real projects with npm and hoistpm and
  compares every field of every lockfile entry. The 18 projects are React/Vite,
  Next.js, Angular, Create React App, NestJS, Nuxt, React Native, Storybook,
  webpack/Jest, SvelteKit, Docusaurus, Astro, Apollo, Electron, Expo, a monorepo
  with conflicting React versions, `overrides`, and a peer conflict. npm refuses
  the Expo and peer conflict projects with `ERESOLVE`, and hoistpm must too.
- `tests/compatibility/steps.sh` compares `package.json` and the lockfile after
  each of 25 installs, removals, updates and dedupes on existing projects.
- `tests/compatibility/files.sh` compares every installed file, mode and symlink
  with those of `npm ci`, scripts included.
- `tests/compatibility/formats.sh` starts from version 1 and 2 lockfiles.

All of these pass on macOS with npm 11.21.3. CI repeats them on Linux, except for
`files.sh`, and runs the test suite on macOS, Linux and Windows.

The reference is npm 11.21. Other versions, including earlier releases of npm 11,
make slightly different choices.

## Supported

Hoisting, peer dependency sets and conflicts, `overrides`, optional and
platform-specific packages (`os`, `cpu`, `libc`), bundled dependencies, aliases,
workspaces, git/GitHub/URL/file/directory dependencies, `engines`, scoped
registries and credentials, proxies and custom CAs, lifecycle scripts with npm's
environment, `node-gyp`, global installs, lockfile versions 1 (read), 2 and 3.

## Known differences

- `npm-shrinkwrap.json` inside a *dependency* is not applied. At the root of a
  project it is.
- Lockfile v1 is read and upgraded to v3; it is never written. npm leaves some
  fields such as `license` out of the upgraded file. hoistpm includes them, with the
  values npm writes for the same packages otherwise.
- `install-strategy=linked` is not implemented.
- Registry signature and provenance verification (`npm audit signatures`) and
  `--provenance` are not implemented.
- `npm login` supports web login; legacy username and password login is not.
- These npm commands do not exist in hoistpm: `access`, `bugs`, `completion`,
  `deprecate`, `diff`, `docs`, `doctor`, `edit`, `explore`, `find-dupes`, `hook`,
  `link`, `org`, `owner`, `pkg`, `profile`, `query`, `repo`, `search`, `star`,
  `team`, `token`, `unpublish`. Use npm for them.
- `audit` lists each vulnerable package with the path that leads to it. It does
  not list the packages in between as vulnerable themselves, so its count is
  lower than npm's.
