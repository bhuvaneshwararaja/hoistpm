# Configuration

hoistpm reads npm's configuration. If npm works on your machine, including with a
private registry or a proxy, hoistpm needs no setup.

## Where settings come from

The first place that has a setting wins:

1. The command line: `--registry=https://npm.example.com`
2. The environment: `npm_config_registry=https://npm.example.com`
3. The project: `.npmrc` next to `package.json`
4. You: `~/.npmrc`
5. The machine: `<prefix>/etc/npmrc`

`policy` is the exception: the policies of all five are combined, so that a
project cannot switch off the policy of its organization.

`hoistpm config list` shows the result and the origin of every setting.
`hoistpm config set <key> <value>` writes to `~/.npmrc`; add `--location=project`
for the project file. In an `.npmrc`, `${NAME}` is replaced by an environment
variable.

## Settings of hoistpm

| Setting | Default | Meaning |
|---|---|---|
| `hoistpm-cache` | `~/.hoistpm` | Location of the package store. The variable `HOISTPM_CACHE` takes precedence |
| `link-method` | `auto` | How packages get into `node_modules`: `auto`, `copy` or `hardlink` |
| `policy` | none | Organization [policy](security.md#policies): a path or https URL |

`auto` uses copy-on-write clones where the file system has them, and copies
otherwise. `hardlink` saves space on other file systems, but editing a file in
`node_modules` then changes it for every project.

## Common npm settings

| Setting | Default | Meaning |
|---|---|---|
| `registry` | `https://registry.npmjs.org/` | Where packages come from |
| `@scope:registry` | none | Registry for one scope |
| `omit`, `include` | none | Dependency types to leave out. `NODE_ENV=production` implies `omit=dev` |
| `save-exact`, `save-prefix` | `false`, `^` | How versions are saved |
| `legacy-peer-deps`, `strict-peer-deps` | `false` | Treatment of peer dependencies |
| `engine-strict` | `false` | Fail on packages that do not support your Node.js version |
| `ignore-scripts` | `false` | Run no install scripts |
| `min-release-age` | `0` | Ignore versions younger than this many days |
| `lockfile-version` | keep, or `3` | Write lockfile version `2` or `3` |
| `package-lock` | `true` | Use a lockfile |
| `audit`, `fund` | `true` | Report vulnerabilities and funding after an install |
| `maxsockets` | `96` | Parallel requests |
| `fetch-retries` | `2` | Attempts after a failed request |
| `fetch-timeout` | `60000` | Milliseconds without any data before a request fails |
| `script-shell` | `sh` or `cmd` | Shell for scripts |
| `os`, `cpu`, `libc`, `node-version` | your system | Install for another platform |

## Private registries

```ini
@acme:registry=https://npm.acme.example/
//npm.acme.example/:_authToken=${ACME_NPM_TOKEN}
```

Packages of `@acme` come from that registry, everything else from npmjs.org.
Credentials belong to a host and path, and are sent nowhere else. `_auth`, and
`username` with `_password`, work too.

Keep tokens out of the repository: use a variable as above, or put the token
line in `~/.npmrc`.

## Proxies and certificates

`proxy`, `https-proxy` and `noproxy` set a proxy. `cafile`, or the variable
`NODE_EXTRA_CA_CERTS`, adds certificates that your company uses. Avoid
`strict-ssl=false`: it accepts any certificate, including an attacker's.

## Environment variables

| Variable | Meaning |
|---|---|
| `npm_config_<setting>` | Any setting, with `_` for `-` |
| `HOISTPM_CACHE` | Location of the package store |
| `HOISTPM_LOG` | Log filter, for example `hoistpm::resolver=trace` |
| `CI` | Turns off questions and progress bars |
| `SOURCE_DATE_EPOCH` | Timestamp for reproducible SBOMs |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Send a trace of each command to this collector |
| `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_SERVICE_NAME` | Headers and service name for it |

hoistpm collects no usage data. It contacts the registry, the hosts of Git and URL
dependencies, and the policy and trace addresses you configure.
