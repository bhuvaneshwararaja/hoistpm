# Continuous integration

On a build server, use `hoistpm ci`. It installs exactly what the lockfile says and
fails if the lockfile does not match `package.json`.

```sh
hoistpm ci
hoistpm run build
```

Set `CI=true` if your service does not. It turns off questions and progress
bars.

## GitHub Actions

There are no prebuilt binaries yet, so this workflow builds hoistpm once and caches
it. Pin a commit you have reviewed.

```yaml
name: Build
on: [push, pull_request]
jobs:
  build:
    runs-on: macos-latest
    env:
      HOISTPM_REPOSITORY: https://github.com/bhuvaneshwararaja/hoistpm
      HOISTPM_COMMIT: <commit sha>
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-node@v4
        with:
          node-version: 24
      - uses: actions/cache@v4
        id: hoistpm
        with:
          path: ~/.cargo/bin/hoistpm
          key: hoistpm-${{ runner.os }}-${{ runner.arch }}-${{ env.HOISTPM_COMMIT }}
      - if: steps.hoistpm.outputs.cache-hit != 'true'
        run: cargo install --locked --git "$HOISTPM_REPOSITORY" --rev "$HOISTPM_COMMIT" hoistpm
      - uses: actions/cache@v4
        with:
          path: ~/.hoistpm
          key: store-${{ runner.os }}-${{ hashFiles('package-lock.json') }}
          restore-keys: store-${{ runner.os }}-
      - run: hoistpm ci
      - run: hoistpm run build
```

The example uses macOS because hoistpm has not been tested on Linux yet.

## Cache the store

The store is `~/.hoistpm`, or wherever `HOISTPM_CACHE` points. Cache that folder
rather than `node_modules`, because `hoistpm ci` deletes `node_modules` first.
Packages are checked against the lockfile's hashes when they are downloaded, not
each time they are taken from the store. So use only a cache that nobody
untrusted can write to. `hoistpm cache verify` finds damaged files, but not
deliberate changes: the hashes it compares with are in the same folder.

## Fail on problems

Each of these exits with 1 when it finds something:

```sh
hoistpm policy                        # blocked packages, licenses, registries
hoistpm audit --audit-level=high      # known vulnerabilities
hoistpm licenses                      # licenses the policy does not allow
```

The policy is enforced during `hoistpm ci` too. The separate command is useful for a
quick check that installs nothing.

## Keep records

```sh
hoistpm sbom --sbom-format=cyclonedx > sbom.json
hoistpm ci --json > install.json
```

Set `SOURCE_DATE_EPOCH` to get the same SBOM from the same lockfile every time.

To find out why an install is slow, use `hoistpm ci --timing`, or set
`OTEL_EXPORTER_OTLP_ENDPOINT` to send a trace of each command to your collector.

## Build container images

Copy only the manifests first, so that the install is redone only when they
change. For a smaller image, leave out development dependencies in the last
stage:

```sh
hoistpm ci --omit=dev
```
