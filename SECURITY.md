# Security policy

This page is about vulnerabilities **in hoistpm**. To protect a project that uses
hoistpm, see [Security](docs/security.md) in the documentation.

## Report a vulnerability

Please do not open a public issue. On GitHub, go to the repository's **Security**
tab and choose **Report a vulnerability**. Only the maintainers can read it. If
you cannot use GitHub, write to
[bhuvaneshraja113@gmail.com](mailto:bhuvaneshraja113@gmail.com).

Include the version (`hoistpm --version`), your system, what an attacker can do, and
the steps or files that show it. Remove real tokens.

You will get an answer the same way, and credit in the release notes if you want it.
Please give us time to publish a fix before you share details.

## What counts

hoistpm treats packages, lockfiles, archives and registry responses as untrusted.
These are vulnerabilities, for example:

- A package or lockfile writes or deletes files outside the project and the store.
- Code from a package runs although scripts are disabled or not approved.
- Content is installed that does not match its integrity hash.
- Credentials go to a host they are not configured for, or appear in output.
- A project weakens the policy of its organization.

These are not:

- Install scripts that run because they are allowed. That is the default, as in
  npm. [Script approval](docs/security.md#install-script-approval) restricts it.
- Vulnerabilities in packages from the registry. Report them to their authors.
- Attacks that need control of your user account or its `~/.npmrc`.

## Supported versions

Fixes go into the latest release.
