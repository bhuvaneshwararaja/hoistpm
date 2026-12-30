# Architecture

hoistpm is one binary, `hoistpm`, built from a Cargo workspace. Each crate has one job
and depends only on crates listed above it.

| Crate | Responsibility |
|---|---|
| `hoistpm-semver` | npm's version and range semantics |
| `hoistpm-manifest` | `package.json`, dependency specifiers, platform checks, JSON formatting |
| `hoistpm-integrity` | Subresource Integrity hashes |
| `hoistpm-telemetry` | stage timings, counters, logging, OTLP export |
| `hoistpm-config` | `.npmrc` files, environment, command-line options, credentials |
| `hoistpm-cache` | content-addressed package store and registry metadata cache |
| `hoistpm-extractor` | tarball extraction into the store, and packing |
| `hoistpm-workspace` | workspace discovery and selection |
| `hoistpm-lockfile` | `package-lock.json` v1, v2 and v3 |
| `hoistpm-resolver` | the dependency tree |
| `hoistpm-registry` | HTTP client, packuments, version picking |
| `hoistpm-fetcher` | registry, URL, file and git packages into the store |
| `hoistpm-installer` | store to `node_modules`, incremental diffs, `.bin` |
| `hoistpm-lifecycle` | running scripts with npm's environment |
| `hoistpm-security` | policies, script approval, advisories, licenses, SBOMs |
| `hoistpm-core` | the commands |
| `hoistpm` | argument parsing and output |

## An install, step by step

1. **Read** `package.json`, the workspaces, `.npmrc` files and the lockfile.
2. **Prefetch.** For every dependency the lockfile does not already satisfy,
   walk the closure concurrently: fetch metadata, pick a version, continue with
   its dependencies. Tarballs start downloading here, before the tree is final.
3. **Resolve.** Build the tree on one thread, using the prefetched metadata.
   With a complete lockfile, steps 2 and 3 make no requests.
4. **Check policies** against the planned lockfile, before using any package.
5. **Diff** the plan against `node_modules/.package-lock.json`, the record of the
   last install. Only differences are touched.
6. **Fetch** what is missing. The hash is verified before anything is extracted.
7. **Link** packages from the store, outer directories first.
8. **Scripts:** `preinstall`, `install`, `postinstall` of dependencies that
   changed, one phase at a time, then the project's own.
9. **Record** the result: the hidden lockfile, `package.json`, `package-lock.json`.
   All writes are atomic. The hidden lockfile is deleted first and written last,
   so an interrupted install is detected and repaired by the next one.

## Resolver

`hoistpm-resolver` is a Rust implementation of the algorithm in npm's
[Arborist](https://github.com/npm/cli/tree/latest/workspaces/arborist)
(Artistic License 2.0). Where a package lands in `node_modules` is behaviour
programs depend on, so the goal is the same tree, not merely a valid one.

Nodes and edges live in arenas and refer to each other by index. For each unmet
dependency the resolver loads it, with its complete peer set, into a *virtual
root*; conflicts show up there without touching the real tree. The set is then
placed as shallow as possible, deciding `KEEP`, `REPLACE`, `OK` or `CONFLICT` at
every level.

## Store

    <cache>/store/v1/<xx>/<algorithm>-<digest>/      an extracted package
    <cache>/store/v1/<xx>/<algorithm>-<digest>.json  its files, hashes and license
    <cache>/metadata/v1/<registry>/<name>            packuments and validators

Packages are keyed by the hash of their tarball, extracted into a staging
directory and renamed into place, so concurrent processes never see a partial
package. On APFS, `node_modules` entries are copy-on-write clones made with one
system call per package. On Linux they are reflinks where supported, otherwise
copies. Editing files in `node_modules` therefore never alters the store.
`link-method=hardlink` trades that guarantee for speed.

## Memory

Three things keep a large install small. Version entries of a packument stay
compressed in 64 KB blocks until one is picked. A tarball counts against a limit
from the start of its download until it is extracted, so a fast network cannot
run ahead of a slow disk. Archives are unpacked as a stream. On macOS the system
allocator replaces mimalloc: buffers often move between threads, and mimalloc
kept about 40% more memory for the same speed. Linux and Windows use mimalloc;
that choice has not been measured.

## Choices that differ from the original specification

| Suggested | Used | Reason |
|---|---|---|
| `node-semver` crate | `hoistpm-semver` | Must match npm in every corner case; verified against npm's own implementation with random input |
| `redb` or SQLite | plain files, atomic renames | `redb` lets only one process open the database, which breaks concurrent installs sharing a cache. Every lookup is by key, so SQLite would add a C library without a benefit |
| `ssri` | `hoistpm-integrity` | About 100 lines |
| `petgraph` | arenas in the resolver | The tree is edited constantly and needs npm-specific indexes |
