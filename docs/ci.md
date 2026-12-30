# Continuous integration

On a build server, use `rnpm ci`. It installs exactly what the lockfile says and
fails if the lockfile does not match `package.json`.

```sh
rnpm ci
rnpm run build
```

Set `CI=true` if your service does not. It turns off questions and progress
bars.

## GitHub Actions

There are no prebuilt binaries yet, so this workflow builds rnpm once and caches
it. Pin a commit you have reviewed.

```yaml
name: Build
on: [push, pull_request]
jobs:
  build:
    runs-on: macos-latest
    env:
      RNPM_REPOSITORY: https://github.com/bhuvaneshwararaja/rnpm
      RNPM_COMMIT: <commit sha>
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-node@v4
        with:
          node-version: 24
      - uses: actions/cache@v4
        id: rnpm
        with:
          path: ~/.cargo/bin/rnpm
          key: rnpm-${{ runner.os }}-${{ runner.arch }}-${{ env.RNPM_COMMIT }}
      - if: steps.rnpm.outputs.cache-hit != 'true'
        run: cargo install --locked --git "$RNPM_REPOSITORY" --rev "$RNPM_COMMIT" rnpm-cli
      - uses: actions/cache@v4
        with:
          path: ~/.rnpm
          key: store-${{ runner.os }}-${{ hashFiles('package-lock.json') }}
          restore-keys: store-${{ runner.os }}-
      - run: rnpm ci
      - run: rnpm run build
```

The example uses macOS because rnpm has not been tested on Linux yet.

## Cache the store

The store is `~/.rnpm`, or wherever `RNPM_CACHE` points. Cache that folder
rather than `node_modules`, because `rnpm ci` deletes `node_modules` first.
Packages are checked against the lockfile's hashes when they are downloaded, not
each time they are taken from the store. So use only a cache that nobody
untrusted can write to. `rnpm cache verify` finds damaged files, but not
deliberate changes: the hashes it compares with are in the same folder.

## Fail on problems

Each of these exits with 1 when it finds something:

```sh
rnpm policy                        # blocked packages, licenses, registries
rnpm audit --audit-level=high      # known vulnerabilities
rnpm licenses                      # licenses the policy does not allow
```

The policy is enforced during `rnpm ci` too. The separate command is useful for a
quick check that installs nothing.

## Keep records

```sh
rnpm sbom --sbom-format=cyclonedx > sbom.json
rnpm ci --json > install.json
```

Set `SOURCE_DATE_EPOCH` to get the same SBOM from the same lockfile every time.

To find out why an install is slow, use `rnpm ci --timing`, or set
`OTEL_EXPORTER_OTLP_ENDPOINT` to send a trace of each command to your collector.

## Build container images

Copy only the manifests first, so that the install is redone only when they
change. For a smaller image, leave out development dependencies in the last
stage:

```sh
rnpm ci --omit=dev
```
