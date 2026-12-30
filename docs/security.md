# Security

## Always on

- The SHA-512 (or other declared) hash of each tarball is verified before it is
  extracted. A mismatch is fatal.
- Archive entries outside the package directory, links and device files are
  dropped. Setuid bits are cleared.
- Lockfile entries that point outside the project are rejected.
- Credentials are sent only to the registry they are configured for.
- Git and URL arguments cannot be interpreted as command-line options.

## Install script approval

By default install scripts run, as in npm. Adding a list to `package.json`
restricts them to approved packages:

```json
{ "rnpm": { "allowScripts": ["esbuild", "sharp@^0.33"] } }
```

`rnpm approve-scripts` shows which packages have scripts and what they run.
`rnpm approve-scripts <name>` approves one; `rnpm rebuild` then runs it.

## Policies

`rnpm-policy.json` in the project is enforced on every install:

```json
{
  "blockedPackages": ["event-stream@3.3.6", { "package": "@bad/*", "reason": "INC-42" }],
  "allowedRegistries": ["https://registry.npmjs.org"],
  "licenses": { "allow": ["MIT", "ISC", "Apache-2.0"], "exceptions": ["some-package"] },
  "minimumReleaseAgeDays": 3,
  "scripts": "approved",
  "allowScripts": ["esbuild"],
  "requireIntegrity": true
}
```

Unknown fields are errors, so a typo cannot disable a rule.

An organization sets `policy=<path or https URL>` in a shared `.npmrc`. The
policies of every `.npmrc`, the environment, the command line and the project are
combined, and none can weaken another: a project cannot approve scripts that the
organization has not, or replace the policy with its own `policy=` line. If the policy cannot be
loaded, and no earlier copy is cached, the install fails.

A policy is a guard rail, not a sandbox: someone who controls the machine's
configuration can remove it. Enforce it in CI too, with `rnpm policy`.

`minimumReleaseAgeDays` applies when versions are chosen. Versions already in the
lockfile are not re-checked.

## Reports

`rnpm audit`, `rnpm licenses`, `rnpm policy` and
`rnpm sbom --sbom-format=cyclonedx|spdx`. All accept `--json` and exit with a
non-zero status when they find a problem (SBOM generation does not judge).
SBOM timestamps honour `SOURCE_DATE_EPOCH`, for reproducible output.
