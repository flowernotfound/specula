# Specula — Guide for Agents

**Specula** (command: `specula`): a lightweight editor and workspace for developing with AI agents.

## Commands

- `mise run check` — the checks to run before a push (comments, crate dependency direction, fixed waits in tests, script tests, secrets, workflows, Rust fmt, clippy and test). CI (`.github/workflows/ci.yml`) runs the same checks on every PR and push to main
- `mise run check:changed` — the checks narrowed to the changed crates and the crates that depend on them (what the end-of-work hook runs; see [checks.md](./docs/development/checks.md))
- `mise run fmt` — format the Rust code
- `mise tasks ls` — list the tasks

## Pointers

- [docs/README.md](./docs/README.md) — map of `docs/` (find any document not listed here from it)
- [docs/epics/README.md](./docs/epics/README.md) — the list of epics and where tasks are filed (**always read it at the start of a new conversation**)
- [docs/requirements/README.md](./docs/requirements/README.md) — requirements. The Musts (N1–N4: lightness, long-running stability, Japanese IME, terminal rendering performance) come first
- [docs/architecture/README.md](./docs/architecture/README.md) — tech stack and crate layout
- [docs/decisions/](./docs/decisions/README.md) — ADRs
- [docs/development/](./docs/development/README.md) — development environment, git, comment conventions

## Rules

The rules and the mechanisms that enforce them. When the same mistake happens twice, fix a row without enforcement at a higher layer (structure → types → lint and checks → tests → docs), and delete a row once the mistake can no longer happen. In the third column, "Judgment" means it needs judgment and cannot be automated, an ID such as "E00-xxx" means that task turns it into a check, "Candidate" means a check candidate not yet filed, and "—" means a check stops it.

| Rule | Enforcement | Why not enforced or only partly / Plan |
|---|---|---|
| Build new features and structural refactors with the `feature-workflow` skill. Put design.md in `docs/epics/EXX-{topic}/{ID}/`, and file tasks in the open-task list (「未着手の一覧」) of the epic's `tasks.md` | None | Judgment |
| Follow [docs/development/code-comments.md](./docs/development/code-comments.md) for code comments (both when writing and when deleting them). Write comments and strings under `crates/` in English. Only the Japanese UI text goes in the Japanese side (`JA` and the like) of each crate's `texts.rs` | Partly: `scripts/check-comments.py` stops task IDs, PR numbers, ADR numbers, emphasis, references to other places, claims about constraints and positions without a start; the shape of Rust test headings (`Summary` in one sentence, `Act` and `Assert`, asserts after `Assert`, a blank line before a heading); Japanese in comments under `crates/`; Japanese in log, `panic!`-family, `.expect()` and `#[ignore]` messages; and Japanese strings outside `texts.rs` in production code (Claude Code hook, pre-commit, `mise run check`). Matching heading content against the code, and the language of `assert` messages in test code, cannot be automated | Judgment |
| Follow [docs/development/testing.md](./docs/development/testing.md) for tests (do not wait a fixed time before checking; check that something does not happen by waiting for a later event; do not touch the user's HOME or settings) | Partly: `scripts/check-test-waits.py` stops Rust `sleep` and `park_timeout` under `crates/` unless the place is in the list of places that take time as input (pre-commit, `mise run check`, end-of-work hook). It does not look at aliases, empty loops, `recv_timeout`, how non-occurrence is checked, or writes to HOME | Judgment |
| Write commit messages and PRs (title and body) in English. The first line of a commit message has the form `<type>(<scope>): summary` ([git.md](./docs/development/git.md)) | Partly: the commit-msg hook (`scripts/check-commit-msg.py`) stops a malformed first line and Japanese characters in the first line and body. PRs and commits squashed on GitHub are not checked | Judgment |
| In Bash, never skip checks (`--no-verify`, `LEFTHOOK=0`, `HUSKY=0`, `git -c core.hooksPath`), rewrite history (force push), discard work in progress at once (`reset --hard`, `checkout .`, `restore .`, `clean -f`), use `git stash` (shared by all worktrees), or `rm -rf` outside the allowed places | A Claude Code hook (`.claude/hooks/pre-bash-guard.py`) stops these before they run and returns the reason and an alternative. The hook's tests run with `mise run check:hooks` (local only; not part of `mise run check`) | — |
| Never commit secrets (API keys, tokens, private keys). For a false positive, add an exclusion naming the file to `.gitleaks.toml` and write the reason. Do not silence it with a `gitleaks:allow` comment or `.gitleaksignore` | Partly: gitleaks stops them (`secrets` in `lefthook.yml` at pre-commit; `check:secrets` in `mise run check` for the whole history). `gitleaks:allow` is disabled with `--ignore-gitleaks-allow`. `.gitleaksignore` cannot be disabled by a flag, so it is a protected file. Forms the default rules do not catch get through | Judgment |
| Write an ADR (`docs/decisions/`) when changing a design decision. Do not rewrite a merged ADR | None | Judgment |
| Do not widen the scope. When you think of a feature not in the MVP, add it to [backlog.md](./docs/requirements/backlog.md) instead of building it | None | Judgment |
| Keep OS-dependent code (PTY, file watching, IME) behind a trait or a crate boundary | Partly: `scripts/check-arch.py` stops crates other than leaves from depending on OS-dependent external crates (`libc`, `notify`). OS APIs in the standard library are not checked | Judgment |
| Crate dependencies follow the layer table in ADR-0007 (lower layers do not depend on upper layers, screens do not depend on each other, leaves do not depend on gpui; exceptions are as listed in the ADR-0007 table) | `scripts/check-arch.py` checks normal, dev and build dependencies against the table and stops violations. It also stops cycles and mismatches between the layer table and the workspace crates (pre-commit, `mise run check`) | — |
| Abstract a feature that depends on a specific agent (such as Claude Code) before adding it | None | Judgment |
| Do not break the Japanese IME. In particular, the Enter that commits a conversion must not be sent to the PTY | None | E01-ime turns it into a test |
| Check the source or the official docs before writing against the GPUI and libghostty-vt APIs; do not rely on memory | None | Judgment |
| Install development tools with mise. Do not install them on the machine with `brew install` or official installers. Full Xcode is the last resort | Partly: `pre-bash-guard.py` stops `brew install`, `upgrade` and `reinstall` | Judgment (official installers and the like) |
| Do not get around lint or checks by loosening their settings (fix the code) | None | Judgment |
| When changing a protected file (listed below), write the reason in the commit or PR description | None | Judgment |

## Protected Files

- `CLAUDE.md` / `.claude/settings.json` / `.claude/hooks/*`
- `mise.toml` / `lefthook.yml` / `.gitleaks.toml` / `.gitleaksignore`
- `.github/workflows/*`
- `scripts/check-comments.py`

## Coding Principles

- YAGNI / KISS / DRY. Do not abstract ahead of time on the grounds of future requirements. Keeping OS dependencies contained is the exception (requirement N9)
- The app is unreleased, so compatibility needs no care (no backward compatibility, migration periods or old and new side by side). Do not lower the quality bar

## Communication

- Present design decisions as **multiple choice + a recommendation + the reason**
- Ask about unclear points and ambiguous requirements that need judgment; do not proceed on guesses. Proceed without asking on work that needs no judgment
