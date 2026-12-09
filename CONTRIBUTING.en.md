# Contributing to Dayana

Español: [CONTRIBUTING.md](CONTRIBUTING.md)

Thanks for wanting to help. Before you start, read the [code of conduct](CODE_OF_CONDUCT.md) (in Spanish). Report security flaws privately, as described in [SECURITY.md](SECURITY.md).

## Language

- Code names: English.
- Comments, documentation and user-facing text: Spanish.
- Issues and PRs: Spanish or English.

## Every change starts with an issue

Nothing is worked on without an issue. Find an existing one or open a new one, and cite its number in the PR. A new bug that comes out of the work on another issue does not open a new issue: it is added as a sub-task (`- [ ]`) to that issue.

The `#n` numbers in commits and documents from before publication belong to the original repository and do not match the issues here.

Labels (in English):
- `type:` bug, feature, design, docs, security, performance, chore, accessibility;
- `status:` todo, in progress, in review, waiting, blocked (only one at a time);
- `priority:` critical, high, medium, low;
- `os:` common, windows, linux, macos;
- `desktop:` gnome;
- `area:` providers, voice, tools, approvals, window, island, google, data, installer;
- `needs real test`, `good first issue`, `help wanted`.

## Code rules

**Forbidden in production code**, unless justified in a comment in the code itself:
- `unwrap()` and `expect()`;
- discarding a `Result` with `let _ =` or `.ok()`;
- default values that hide a failure.

**Mandatory automated tests:** security (what is critical and what is not), provider fallback, and every new requirement.
- No real network: providers are mocked.
- No real system effects: no real `sudo`, deletions or D-Bus. Use test doubles.

**Dependencies (crates):** only if justified in the issue, widely used, maintained and license-compatible. `Cargo.lock` is committed.

## Gates before submitting

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```

Also:
- if you touch `dayana-voice`: `cargo test -p dayana-voice --features bench`;
- if you touch `dayana-ui` or `extension/`: run the island tests from `extension/dayana@andresdvst.github.io/`: `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )`.

## Security

**Critical actions (RF-05):** they require user approval. None runs without it, and tests must prove it.
- `sudo`, always with its own window: exact command and what it does;
- writing code to files;
- installing software;
- deleting files;
- changes on GitLab or GitHub;
- shutting down, rebooting and logging out.

Read-only actions run without asking.

**Secrets:** never in issues, commits, PRs or logs. API keys are never requested in chat or shown. The `sudo` password never goes through the AI model.

## Multiple operating systems

Dayana is multi-OS. The order is Windows, then Linux, then macOS. A change for one OS must not break another. Progress is tracked in [PROGRESO-GENERAL.md](PROGRESO-GENERAL.md), [PROGRESO-WINDOWS.md](PROGRESO-WINDOWS.md), [PROGRESO-LINUX.md](PROGRESO-LINUX.md) and [PROGRESO-MACOS.md](PROGRESO-MACOS.md) (in Spanish).

## Commits

In Spanish:

```
type(scope): description [RF-xx] (#n)
```

Types: `feat`, `fix`, `test`, `docs`, `refactor`, `chore`. `#n` is the issue.

## AI-assisted contributions

Allowed if declared: with the PR checkbox or a `Co-Authored-By` line in the commit. They pass the same gates as any other, and the submitter is responsible for them.

## License and CLA

Dayana is distributed under GPL-3.0-or-later (see [LICENSE](LICENSE) and [NOTICE](NOTICE)). To contribute you must sign the [Contributor License Agreement (CLA)](CLA.en.md): you keep your copyright and allow your contribution to be distributed under the GPL and also under other licenses, including a commercial one. A bot asks for it on your first PR.
