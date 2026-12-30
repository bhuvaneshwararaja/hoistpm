# Changelog

Changes that users will notice. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Before 1.0, minor versions may
contain breaking changes.

## Unreleased

- `hoistpm check` finds what can break although the install succeeded: imports that
  are missing from `package.json`, missing or unsuitable dependencies, and
  packages that see a different version of a peer dependency than their users.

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
