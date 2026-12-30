# Commands

npm's options work as usual, anywhere on the command line. This page describes
each command and the options that matter most for it.

## Options for every command

| Option | Effect |
|---|---|
| `--json` | Print a structured result on stdout. Errors become `{"error": {"code", "summary"}}` |
| `--dry-run` | Show what would happen, change nothing (installing, packing, publishing) |
| `-w <name>`, `--workspaces` | Work on one or all workspaces |
| `--include-workspace-root` | Include the root project too |
| `-C <dir>`, `--prefix <dir>` | Use another project directory |
| `--timing` | Print a profile of the stages |
| `--offline` | Never use the network |
| `--prefer-offline` | Use cached metadata without checking whether it is current |
| `-s`, `--silent` | Print results and problems only |
| `--loglevel <level>` | `silent`, `error`, `warn`, `verbose` or `silly` |

Inside a workspace folder, commands apply to that workspace.

## Dependencies

### hoistpm install

```sh
hoistpm install                       # everything in package.json
hoistpm install <package>...          # add packages
```

Aliases: `i`, `add`. A package can be written as:

| Form | Example |
|---|---|
| Name, version, range or tag | `react`, `react@18.3.1`, `react@^18`, `react@next` |
| Alias | `react17@npm:react@17` |
| Git | `github:user/repo#v1.2.0`, `git+ssh://git@host/repo.git#semver:^2` |
| Tarball | `./lib-1.0.0.tgz`, `https://example.com/lib.tgz` |
| Folder | `../shared` |

| Option | Effect |
|---|---|
| `-D`, `-O`, `-P`, `--save-peer` | Save to dev, optional, regular or peer dependencies |
| `-E`, `--save-exact` | Save the exact version instead of a `^` range |
| `--no-save` | Do not change `package.json` or the lockfile |
| `-g`, `--global` | Install commands for the whole machine |
| `--omit=dev`, `optional` or `peer` | Leave out a type of dependency; repeatable |
| `--package-lock-only` | Update the lockfile, install nothing |
| `--legacy-peer-deps` | Ignore peer dependencies |
| `--force` | Install despite conflicting peer dependencies |
| `--ignore-scripts` | Run no install scripts |
| `--before <date>`, `--min-release-age <days>` | Ignore versions published later than that |
| `--no-audit`, `--no-fund` | Skip the vulnerability check or the funding note |

### hoistpm ci

```sh
hoistpm ci
```

Deletes `node_modules` and installs exactly what the lockfile says. It fails if
the lockfile is missing or does not match `package.json`, and never changes
either. Use it on [build servers](ci.md).

### hoistpm uninstall

```sh
hoistpm uninstall <package>...
```

Aliases: `rm`, `remove`, `un`. Add `-g` for global packages.

### hoistpm update

```sh
hoistpm update                        # everything
hoistpm update <package>...
```

Moves packages to the newest versions their declared ranges allow. To go beyond
the range, install the version: `hoistpm install react@19`.

### hoistpm dedupe

Removes copies of a package where one version satisfies every dependent.

### hoistpm prune

Removes packages from `node_modules` that the project does not need. With
`--omit=dev` it also removes development dependencies, for example before you
copy an application into an image.

### hoistpm rebuild

```sh
hoistpm rebuild [package]...
```

Runs install scripts again and recreates the links in `node_modules/.bin`. Use
it after you change the Node.js version or
[approve a script](security.md#install-script-approval).

## Running code

### hoistpm run

```sh
hoistpm run                           # list the scripts
hoistpm run <script> [-- <argument>...]
```

Runs `pre<script>` and `post<script>` too. `hoistpm test`, `start`, `stop` and
`restart` are shortcuts. With `--workspaces`, workspaces without the script are
skipped. `--if-present` makes a missing script succeed.

### hoistpm exec

```sh
hoistpm exec <command> [argument]...
hoistpm exec --package=<package> -- <command>
hoistpm exec -c '<shell command>'
```

Alias: `x`, or `hoistx`. Uses the command in `node_modules` if there is one.
Otherwise it asks, installs the package into the store and runs it from there.
`--yes` answers the question, `--no-yes` refuses.

Options for hoistpm go before the command; everything after it belongs to the
command.

### hoistpm init

```sh
hoistpm init                          # write a package.json
hoistpm init vite my-app              # run create-vite
hoistpm init @scope                   # run @scope/create
```

`-y` accepts the defaults.

## Understanding a project

### hoistpm ls

```sh
hoistpm ls [package]...
```

Lists direct dependencies. `--all` prints the whole tree, `--depth=<n>` part of
it. With a package name, it shows every way that package is reached. Missing
packages make it exit with 1.

### hoistpm why

```text
$ hoistpm why loose-envify
loose-envify@1.4.0
node_modules/loose-envify
  loose-envify@"^1.1.0" from react@18.3.1
  node_modules/react
    react@"^18.3.1" from the root project
```

Explains why each copy of a package is installed. Alias: `explain`.

### hoistpm impact

```text
$ hoistpm impact react@19
react: 1 copy installed (18.3.1)
  2 direct and 0 transitive dependents
  reached through: react, react-dom

Changing to 19.3.1 (breaking by semver):
  - no longer needs loose-envify

  rejects the root project (prod react@"^18.3.1")
  rejects react-dom@18.3.1 (peer react@"^18.3.1")
```

Shows what depends on a package before you change it. With a version, it also
shows which dependents accept it and how its own dependencies differ.

### hoistpm graph

```sh
hoistpm graph [package]... --format=mermaid   # or dot, json
```

Prints the dependency graph. With package names, only what leads to them. For a
picture: `hoistpm graph react --format=dot | dot -Tsvg > graph.svg`.

### hoistpm outdated

Lists direct dependencies that have newer versions, and exits with 1 if there
are any. `--all` includes indirect ones.

### hoistpm view

```sh
hoistpm view <package>[@version] [field]...
hoistpm view react version dist-tags.latest
```

Shows what the registry knows about a package. Aliases: `info`, `show`.

### hoistpm workspaces

Lists workspaces and how they use each other.

### hoistpm fund

Lists the funding pages of installed packages.

## Security

[Security](security.md) explains these in detail.

| Command | Effect |
|---|---|
| `hoistpm audit` | Report known vulnerabilities; exits with 1 if there are any |
| `hoistpm audit --audit-level=high` | Fail only from this severity: `low`, `moderate`, `high`, `critical` |
| `hoistpm audit fix` | Update to safe versions within the declared ranges; with `--force`, beyond them |
| `hoistpm licenses` | Count packages by license; `--long` names them |
| `hoistpm sbom --sbom-format=cyclonedx` | Write a software bill of materials; also `spdx` |
| `hoistpm policy` | Check the lockfile against the policy, install nothing |
| `hoistpm approve-scripts [package]...` | Review or approve install scripts |

## Publishing

### hoistpm version

```sh
hoistpm version <patch|minor|major|prepatch|preminor|premajor|prerelease|1.2.3>
```

Changes the version in `package.json` and the lockfile. In a Git repository it
also commits and tags; `--no-git-tag-version` prevents that.

### hoistpm pack

Creates the tarball that `publish` would upload. `--dry-run` only lists its
files. `--pack-destination=<dir>` says where to put it.

### hoistpm publish

```sh
hoistpm publish [folder or tarball]
```

| Option | Effect |
|---|---|
| `--tag <tag>` | Publish under a tag other than `latest`; required for prereleases |
| `--access public` | Make a new scoped package public |
| `--otp <code>` | One-time password for two-factor authentication |
| `--dry-run` | Do everything except the upload |

### hoistpm dist-tag

```sh
hoistpm dist-tag ls [package]
hoistpm dist-tag add <package>@<version> [tag]
hoistpm dist-tag rm <package> <tag>
```

### Accounts

`hoistpm login` opens the registry's web login and saves a token in `~/.npmrc`,
readable only by you. `hoistpm logout` revokes and removes it. `hoistpm whoami` prints
the account.

## Maintenance

| Command | Effect |
|---|---|
| `hoistpm cache dir` | Print the location of the store |
| `hoistpm cache ls` | List stored packages |
| `hoistpm cache verify` | Check every stored file and remove damaged packages |
| `hoistpm cache clean` | Delete the store |
| `hoistpm config list` | Show settings and where each comes from; tokens are hidden |
| `hoistpm config get`, `set`, `delete` | Read or change settings, see [Configuration](configuration.md) |
| `hoistpm ping` | Check the connection to the registry |
| `hoistpm root`, `hoistpm prefix` | Print the `node_modules` or project folder; `-g` for the global one |

## Exit codes

A script started by `run`, `test` or `exec` passes on its own exit code. All
other failures exit with 1. `outdated`, `audit`, `licenses`, `policy` and `ls`
also exit with 1 when they find something to report.
