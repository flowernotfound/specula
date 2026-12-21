# Specula

A lightweight editor and workspace for developing with AI agents.

Run agents such as Claude Code, Codex and Gemini CLI in the built-in terminal, and read, search and lightly edit files next to them. Specula has no features for writing code by hand. The name is Latin for "watchtower": a place to oversee the work of several agents.

> **Status**: early prototype.

## Goals

- Light: keep the memory use and startup time of the editor small, and keep them from growing when it stays open for days
- Japanese input from the start: the IME works naturally, including inside the terminal
- Not tied to any particular agent
- Rust + [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) + [libghostty-vt](https://lib.ghostty.org/vt/)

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
