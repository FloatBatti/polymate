# Contributing

Polymate has one maintainer ([@FloatBatti](https://github.com/FloatBatti)), who reviews and merges every pull request. Issues and pull requests are welcome. Read [`AGENTS.md`](AGENTS.md) before your first PR: it says where code goes and the design rules.

Polymate is built on [gentle-shell-gpui](https://github.com/Gentleman-Programming/gentle-shell-gpui), Gentle Shell's desktop app. A problem in Gentle Shell itself (its agents, providers or `/gentle:` commands) belongs to [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell); a problem in this app belongs here.

## Before you start

- **A small fix** (a typo, a clear bug with an obvious cause): open the PR directly.
- **Anything bigger**, a new feature or a design change: open an issue first and describe what you propose, so we agree on it before you spend time.

## Opening your pull request

- **Open it as a Draft** while you're still working.
- **Link the issue** with `Closes #123` in the description.
- **Mark it "Ready for review"** only when:
  - [ ] `cargo fmt` is applied.
  - [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings` passes.
  - [ ] `cargo test` passes.
  - [ ] `node scripts/check-locales.mjs` passes.
  - [ ] You tried it for real, in an isolated copy ([`docs/development.md`](docs/development.md#isolated-testing)).
  - [ ] Visual changes have screenshots in the PR.
  - [ ] The PR says which systems you tried it on (macOS, Windows, Linux).

The maintainer reviews it and either merges it or says what has to change.

## Project rules

- **A string the user reads ships translated.** Interface text lives in `crates/core/locales/` and is drawn with `language::text(cx, "…")`: English is the default and the fallback, Spanish is the second language. Adding, renaming or deleting a key means changing every language file in the same pull request, and `node scripts/check-locales.mjs` (a CI job) fails when the files disagree or when the code asks for a key that does not exist. The same check also fails on new hardcoded text: a string literal given straight to `.label("…")`, `.child("…")`, `.tooltip("…")`, `.title(…)`, `.placeholder(…)`, `.description(…)`, `PopupMenuItem::new(…)` and similar sinks (outside `#[cfg(test)]` and test files). Brands, commands, key names and text that must stay as is go in `scripts/locale-literals.allow.json` with a reason; its `known_untranslated` list is existing debt that can only shrink (an entry whose text is gone fails the check, so delete it when you translate the string). Never translate agent or model output, prompts, Gentle Shell's own messages, or user content; brand names, commands and key syntax stay as they are.
- **Spanish text is neutral Spanish.** Use tú forms and no voseo: `Pega`, `Elige`, `tienes`, `Cuando lo pides`, not `Pegá`, `Elegí`, `tenés`, `Cuando lo pedís`; `aquí`, not `acá`.
- **One PR, one topic.** A bug found along the way goes in its own PR ([ADR 0003](docs/adr/0003-behavior-preserving-refactors.md)).
- **Changes to `.github/`, `Cargo.*`, `build.rs`, `packaging/` or the updater** get a closer review ([`docs/security.md`](docs/security.md)).
- **Never test on the app you're using:** use an isolated copy so your data stays safe ([`AGENTS.md`](AGENTS.md#testing-without-breaking-anything)).
