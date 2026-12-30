# Changelog

Changes that users will notice. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Before 1.0, minor versions may
contain breaking changes.

## 0.2.0 - 2026-12-30

Five new commands, and one that can do more. None of them changes your project.

- `hoistpm check` finds what can break although the install succeeded: imports that
  are missing from `package.json`, missing or unsuitable dependencies, and
  packages that see a different version of a peer dependency than their users.
- `hoistpm predict` finds out from the lockfile whether an install would fail on
  other systems and Node.js versions.
- `hoistpm compare` installs a copy of the project with npm, pnpm or Bun, and shows
  what your code would get differently.
- `hoistpm bench` measures time, processor time, memory and disk space of the
  package managers on your own project.
- `hoistpm disk` shows what `node_modules` folders and caches take up.
- `hoistpm impact` also lists where your files use the package, and which of the
  exports you use are gone in the new version.

## 0.1.1 - 2026-12-30

- Add `THIRD-PARTY-NOTICES.md`, and correct the license named for Arborist: it is
  ISC, not the Artistic License 2.0.
- Clearer error messages, in our own words.

## 0.1.0 - 2026-12-30

The first version.

### Added

- Installing, updating and removing packages with the same result as npm 11,
  including peer dependencies, overrides, workspaces, and Git, file and URL
  dependencies.
- Reading lockfile versions 1 to 3 and writing versions 2 and 3.
- A shared package store, copy-on-write installs and offline mode.
- `run`, `exec`, `init`, `version`, `pack`, `publish` and the registry account
  commands.
- `audit`, `audit fix`, `licenses`, and `sbom` for CycloneDX and SPDX.
- Policies for projects and organizations, and approval of install scripts.
- `impact`, `graph`, `--timing`, `--json` for every command, and OpenTelemetry
  export.
