# AGENTS.md

OpenGateway makes one person's own Claude, ChatGPT and other coding plans work as one behind Claude Code and Codex. One Rust process on their own server. `README.md` is for its users.

## Layout

- `crates/proto`: the translation between the Anthropic Messages and the OpenAI Responses API. No IO, async, clock or randomness.
- `crates/opengateway`: the program.
  - `decide.rs`: the one rule that says who answers, a pure function. `decide/tests/week.rs` replays weeks of trouble.
  - `relay.rs`: a question from arrival to answer: sends, holds back until the first content, listens for silence, streams.
  - `vendor.rs` and `vendor/`: the only place that knows vendors: addresses, headers, sign-ins, how a refusal looks.
  - `book.rs` and `book/`: state in memory, `accounts.db` and `history.db`.
  - `words.rs` and `words/`: facts to sentences, for the page, the terminal and the agents.
  - `door.rs` and `door/`: keys, one-time links, the line pasted on a computer, the pages, the commands.

## Commands

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

All four must pass before a commit. Update snapshots with `INSTA_UPDATE=always cargo test -p proto` and read the diff before keeping it.

## Releases

Bump `version` in `crates/opengateway/Cargo.toml`, commit, then push a `v<version>` tag. `.github/workflows/release.yml` checks that the tag matches, publishes the Linux and macOS programs with checksums and attestations, and pushes the `ghcr.io` image. After editing workflows, run `gh actions-lock` to update `.github/workflows/actions.lock`.

## Code style

Follow `docs/style/rust.md`. The rules that matter most:

- No comments except why-comments for external facts, with a source link. No `///` docs.
- No `unwrap`, `expect`, `panic!` or indexing outside tests. No `println!`.
- `foo.rs` + `foo/` modules, never `mod.rs`. `pub(crate)` in `opengateway`.
- Dispatch over kinds of accounts and APIs is `enum` + exhaustive `match`; never `_ =>` on project enums.
- Same input, same bytes: a translated question must be deterministic so that prompt caches keep hitting.

## What must stay true

- One rule for everybody, without settings. Every trouble is a record with an end; nothing shuts an account out for ever.
- An agent's own bytes go to the vendor whose model it asked for, unchanged except credentials and, after a move, reasoning that another account sealed. Everything else is translated and sent under OpenGateway's own name.
- Nothing tells a vendor that a question comes from a program it does not come from. A Claude plan serves only the real Claude Code.
- An answer names the model that really spoke. Whatever a translation leaves out is named in `x-opengateway-note`; content is never left out silently, the account counts as unable to read the question instead.
- Nothing reaches the agent before the first real content, so trouble until then stays unseen.
- A paid key answers only when no plan that may serve the program can.
- No request to a vendor that no question and no act of the owner caused.
- A renewed sign-in is on disk before it is used.
- A sentence on a screen stands there only when a record says so.
- Vendor facts come from primary sources, linked beside the code when they are not obvious.

## Testing

- Add or update tests for every behaviour you change.
- Changes of the translation need fixtures and reviewed snapshots in `crates/proto/tests`.
- Tests never touch the network. Use local fake servers on 127.0.0.1.
- When running real clients by hand, isolate them: a fresh `CLAUDE_CONFIG_DIR` for Claude Code, a fresh `CODEX_HOME` for Codex.

## Security

- Never log, print or snapshot sign-ins, keys or what was asked and answered. `Secret` hides its value in `Debug`; keep it that way.
- Secrets come in through the page, never as command-line arguments.
- Sanitize captures before adding them to `tests/fixtures/` (paths, ids, tokens).

## Commits

- One commit per reason to change. Message format: `type: description`, lowercase, no period. Types: feat, fix, refactor, docs, test, chore, perf.
- Keep generated files (`target/`) and local notes out of commits.
