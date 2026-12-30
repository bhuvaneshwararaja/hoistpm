# Troubleshooting

Errors start with a code, usually the same one npm uses. With `--json` it is in
`error.code`.

## Error codes

| Code | Meaning | What to do |
|---|---|---|
| `ERESOLVE` | Two packages need incompatible versions of a peer dependency | Update one of them; the message names both. `--legacy-peer-deps` ignores the conflict |
| `ETARGET` | No published version matches | Check the version. With `--before`, `--min-release-age` or a release-age policy, it may be too new |
| `E404` | The registry does not have the package | Check the name, and for a private package the scope's registry |
| `E401`, `ENEEDAUTH` | Missing or rejected credentials | `hoistpm login`, or set a token in [`.npmrc`](configuration.md#private-registries) |
| `E403` | The registry refused | You may lack permission, or the version is already published |
| `EOTP` | A one-time password is needed | Repeat with `--otp=<code>` |
| `EINTEGRITY` | A download does not match the hash in the lockfile | See [below](#eintegrity) |
| `EPOLICY` | A package violates the [policy](security.md#policies) | The message names the rule |
| `ENOTCACHED` | Something is missing from the store while `--offline` is on | Install once with a connection |
| `ENETWORK`, `ETIMEDOUT` | The registry cannot be reached | `hoistpm ping`; check [proxy settings](configuration.md#proxies-and-certificates) |
| `EUSAGE` | Wrong arguments, or `hoistpm ci` without a usable lockfile | For `ci`, run `hoistpm install` and commit the lockfile |
| `ELOCKCONFLICT` | Merge conflict markers in the lockfile | Take either side, then run `hoistpm install` |
| `ELOCKVERSION` | The lockfile is too old or too new for this command | `hoistpm install` upgrades version 1 |
| `ELIFECYCLE` | A script failed | Its output is above the error |
| `ENOSCRIPT` | No such script in `package.json` | `hoistpm run` lists them |
| `EBADENGINE`, `EBADPLATFORM` | The package does not support your Node.js version or system | Use another version of the package or of Node.js |
| `EOVERRIDE` | An override contradicts a direct dependency | Make both the same, or use `$name` in the override |
| `ENOWORKSPACE` | `-w` names no workspace | `hoistpm workspaces` lists them |
| `EGIT` | A `git` command failed | For `hoistpm version`, commit your changes first |
| `EEXIST` | A global command would overwrite a file that is not from npm | Remove the file, or use `--force` |

## EINTEGRITY

The file that arrived is not the one the lockfile was made with. **Do not delete
the lockfile first.** It may be protecting you: someone could have replaced the
package. Compare the hash with that of the same version on the official registry.
The usual harmless causes are a mirror that repacks tarballs, and a private
package that was published again with the same version.

## A package does not work after installing

Its install script may not have run. Check that `ignore-scripts` is off, and list
scripts that are waiting for approval:

```sh
hoistpm approve-scripts
hoistpm approve-scripts <package>
hoistpm rebuild <package>
```

## "waiting for another hoistpm process"

Only one hoistpm process can change a project at a time. The second one continues
when the first is done. The lock disappears with its process, even after a crash,
so there is no lock file to clean up.

## The result differs from npm

Compare with npm 11: other versions make slightly different choices. First check
the [known differences](compatibility.md#known-differences). If yours is not
among them, it is a bug. Please report it with the `package.json` and both
lockfiles, after removing anything private.

## Find out more

```sh
hoistpm install --timing                      # where the time goes
hoistpm install --loglevel verbose            # scripts, retries and warnings
HOISTPM_LOG=hoistpm::resolver=trace hoistpm install  # one component
```
