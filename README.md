# Specula

A lightweight editor and workspace for developing with AI agents.

## Install

```sh
curl -fsSL https://github.com/flowernotfound/specula/releases/latest/download/install.sh | sh
```

This installs the latest Specula into `/Applications`. Apple Silicon only. To install somewhere else, set `SPECULA_INSTALL_DIR` on the `sh` side of the pipe (the directory is created if missing):

```sh
curl -fsSL https://github.com/flowernotfound/specula/releases/latest/download/install.sh | SPECULA_INSTALL_DIR=~/Applications sh
```

## Development

Development tools are managed with [mise](https://mise.jdx.dev/).

```sh
mise install
mise run setup   # fetch libghostty-vt into vendor/ and install the git hooks
mise run check   # the checks to run before pushing
mise run bundle  # build Specula.app
```

## License

Licensed under either of [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE), at your option.
