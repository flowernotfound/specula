# Specula

A lightweight editor and workspace for developing with AI agents.

> **Status**: early prototype.

## Install

Download `Specula-<version>-aarch64.dmg` from [Releases](https://github.com/flowernotfound/specula/releases), open it and drag Specula to Applications. Apple Silicon only.

Specula is not signed with an Apple Developer ID, so macOS blocks the first launch. To open it anyway:

1. Open Specula once and dismiss the warning.
2. Open System Settings, then Privacy & Security.
3. Under Security, click "Open Anyway" next to Specula and confirm.

## Development

Development tools are managed with [mise](https://mise.jdx.dev/).

```sh
mise install
mise run setup   # fetch libghostty-vt into vendor/ and install the git hooks
mise run check   # the checks to run before pushing
mise run bundle  # build Specula.app
```

## Releasing

1. Raise `version` in `[workspace.package]` of `Cargo.toml` in a pull request and merge it.
2. Push an annotated tag: `git tag -a vX.Y.Z -m vX.Y.Z && git push origin vX.Y.Z`.
3. The Release workflow creates a draft Release with the dmg, its minisign signature and `latest.json`. Check them, then publish.

The workflow signs with the secret `MINISIGN_SECRET_KEY` and verifies with `release/minisign.pub`. Make the release key with `minisign -G -W` (no password), because the workflow cannot type one.

If the workflow fails or the draft is wrong, delete the draft and the tag, merge the fix, and tag again:

```sh
gh release delete vX.Y.Z --yes
git push --delete origin vX.Y.Z
git tag -d vX.Y.Z
```

Once a release is published, never reuse its version. Ship X.Y.Z+1 instead.

## License

Licensed under either of [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE), at your option.
