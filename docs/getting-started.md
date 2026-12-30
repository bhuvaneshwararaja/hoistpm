# Getting started

hoistpm installs npm packages. It uses the same registry, `package.json`,
`package-lock.json` and `node_modules` layout as npm, so you can try it on an
existing project without converting anything.

## Install hoistpm

There are no prebuilt binaries yet. Build it from source with
[Rust](https://rustup.rs) 1.89 or newer and a C compiler:

```sh
git clone https://github.com/bhuvaneshwararaja/hoistpm.git hoistpm
cd hoistpm
cargo install --locked --path crates/hoistpm
hoistpm --version
```

`cargo install` puts the binary in `~/.cargo/bin`. Node.js is needed to run
scripts and your application, not to install packages.

To get `rnpx`, link the binary under that name:

```sh
ln -s ~/.cargo/bin/hoistpm ~/.cargo/bin/rnpx
```

> **Platforms.** hoistpm is tested on macOS. The Linux and Windows code compiles,
> but nobody has run it there yet. Reports are welcome.

## Try it on a project

```sh
cd my-app
hoistpm install
```

If the project has a `package-lock.json`, hoistpm installs exactly what it says.
Otherwise it resolves the tree the way npm 11 does and writes one.

Add, change and remove packages as usual:

```sh
hoistpm install express          # to dependencies
hoistpm install -D typescript    # to devDependencies
hoistpm update                   # within the declared ranges
hoistpm uninstall express
```

Run scripts and tools:

```sh
hoistpm run build
hoistpm test -- --watch          # arguments after -- go to the script
hoistpm exec vite build          # a tool from node_modules, or from the registry
```

## Go back to npm

Run `npm install`. Both tools read and write the same files, so there is nothing
to undo. The only thing hoistpm leaves behind is its package store; delete it with
`hoistpm cache clean`.

People on your team can use different tools in the same repository.

## See what an install did

`--timing` shows where the time went. The stages overlap: packages start
downloading while versions are still being resolved.

```text
$ hoistpm install -D vite@5 --timing

added 11 packages, and audited 17 packages in 11.6s

Installation profile (stages overlap)
  read project                5.0 ms  |█                                       |
  load lockfile               0.1 ms  |█                                       |
  fetch metadata           7580.7 ms  |███████████████████████████             |
  resolve tree                0.6 ms  |                          █             |
  fetch packages           2404.9 ms  |                          █████████     |
  link packages              15.2 ms  |                                  █     |
  link bins                   6.9 ms  |                                  █     |
  dependency scripts        599.1 ms  |                                  ███   |
  complete lockfile        1000.7 ms  |                                    ████|
  total                   11635.1 ms
```

Here the slow part was the network. A second project that needs the same
packages takes them from the store.

## Next steps

- [Commands](commands.md): everything hoistpm can do.
- [Configuration](configuration.md): `.npmrc`, private registries, proxies.
- [Security](security.md): policies, script approval, SBOMs.
- [Continuous integration](ci.md): fast and strict installs on a build server.
- [Troubleshooting](troubleshooting.md): what the error codes mean.
