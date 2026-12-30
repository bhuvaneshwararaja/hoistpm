# Third-party notices

hoistpm is available under the [MIT license](LICENSE). To give the same results as
npm, parts of it follow the algorithms, data formats and messages of the libraries
below. It does not include their source files.

| Library | Used for | Copyright |
|---|---|---|
| [@npmcli/arborist](https://github.com/npm/cli/tree/latest/workspaces/arborist) | `resolver`, `lockfile`, `installer` | Copyright npm, Inc. |
| [semver](https://github.com/npm/node-semver) | `semver` | Copyright (c) Isaac Z. Schlueter and Contributors |
| [npm-package-arg](https://github.com/npm/npm-package-arg) | `manifest` | Copyright (c) npm, Inc. |
| [npm-pick-manifest](https://github.com/npm/npm-pick-manifest) | `registry` | Copyright (c) npm, Inc. |
| [pacote](https://github.com/npm/pacote) | `registry`, `fetcher` | Copyright (c) Isaac Z. Schlueter, Kat Marchán, npm, Inc., and Contributors |
| [npm-packlist](https://github.com/npm/npm-packlist) | `extractor` | Copyright (c) Isaac Z. Schlueter and Contributors |
| [bin-links](https://github.com/npm/bin-links) | `installer` | Copyright (c) npm, Inc. |
| [cmd-shim](https://github.com/npm/cmd-shim) | `installer`, the launchers on Windows | Copyright (c) npm, Inc. and Contributors |
| [@npmcli/run-script](https://github.com/npm/run-script) | `lifecycle` | Copyright (c) npm, Inc. |
| [@npmcli/config](https://github.com/npm/cli/tree/latest/workspaces/config) | `config` | Copyright (c) npm, Inc. |
| [@npmcli/map-workspaces](https://github.com/npm/map-workspaces) | `workspace` | Copyright npm, Inc. |
| [libnpmexec](https://github.com/npm/cli/tree/latest/workspaces/libnpmexec) | `commands` | Copyright (c) GitHub Inc. |
| [libnpmpublish](https://github.com/npm/cli/tree/latest/workspaces/libnpmpublish) | `commands` | Copyright npm, Inc. |
| [init-package-json](https://github.com/npm/init-package-json) | `commands` | Copyright npm, Inc. |

All of them are available under the ISC license:

> Permission to use, copy, modify, and/or distribute this software for any purpose
> with or without fee is hereby granted, provided that the above copyright notice
> and this permission notice appear in all copies.
>
> THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
> REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND
> FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
> INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS
> OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER
> TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
> THIS SOFTWARE.

## Rust crates

Cargo downloads the crates listed in `Cargo.lock` from crates.io when hoistpm is
built. Each comes with its own license. All of them can be used under permissive
terms such as MIT, Apache-2.0, BSD, ISC, Zlib or Unicode-3.0.

## Fonts

The website uses Zilla Slab, Fira Sans and Fira Mono, copyright The Mozilla
Foundation and others, under the SIL Open Font License 1.1. The full text is
published with the fonts, in `fonts/LICENSE.txt`.
