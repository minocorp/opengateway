# Rust style

The defaults are the [Rust Style Guide](https://doc.rust-lang.org/style-guide/) and the [API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html). This file is what goes beyond them or differs.

## Principles

- Code explains itself. Names and types carry the meaning; comments are the last resort.
- Write nothing that is not needed: abstractions, dependencies, features, options, comments, macros.
- Tools enforce what they can: rustfmt with its defaults, the lints in `Cargo.toml` and `clippy.toml`, CI. Fix the code rather than silencing a lint.
- Make invalid states unrepresentable. Use enums and exhaustive `match` so that the compiler catches omissions.

## Comments

The default is no comment. Before writing one, check whether a better name or type removes the need.

- Never describe what the code does.
- A comment says why, when the reason is an external fact the code cannot show (protocol behaviour, vendor quirk, workaround). Link the source.
- No `///` or `//!`: this is an application, not a published library.
- No commented-out code, `TODO`, `FIXME`, section banners, change logs or author notes.
- Silence a lint with `#[expect(lint, reason = "...")]`, never `#[allow]`.

```rust
// Anthropic refuses a text block without anything to read.
// https://platform.claude.com/docs/en/api/messages
(!text.trim().is_empty()).then(|| Body::Text { text }.into())
```

## Modules and names

- `foo.rs` plus `foo/`, never `mod.rs`.
- One concept per file. Split by responsibility, not by length.
- Visibility is private by default. In `opengateway` use `pub(crate)`; plain `pub` is for what `proto` offers.
- No `util`, `common`, `helpers` or `misc` modules and no `Manager`, `Handler`, `Helper` or `Impl` suffixes.
- `proto` does not know `opengateway`. It has no IO, async, clock or randomness: pass times and ids in as arguments.

## Types and errors

- State and kind are enums. Put data in variants instead of combining several booleans and options.
- Never match your own enums with `_ =>`. Adding a variant must break the build.
- Dispatch over kinds and APIs with `enum` and `match`, not trait objects.
- Secrets implement `Debug` by hand to hide their value, and neither `Display` nor `Serialize`.
- An error that a caller branches on, or whose words reach somebody, is an enum. One that is only reported is `anyhow` with `.context("...")`.
- Error messages start lowercase and have no trailing period, unless they are sentences a person reads.
- No `unwrap`, `expect`, `panic!` or indexing outside tests.
- A discarded `Result` must show in the code why discarding is right.

## Async and IO

- Never block in async code. rusqlite is synchronous: the history is written by a thread of its own, and long reads go to `spawn_blocking`.
- Never hold a `std::sync::Mutex` guard across `.await`.
- Channels are bounded.
- Every branch of `tokio::select!` is cancel-safe.
- A client that hangs up cancels the request to the vendor. Only what must outlive it, such as a renewal, is spawned.
- Answers are relayed event by event, never collected for a client that asked for a stream.
- The server's log goes through `note`. It never holds what was asked or answered, or a sign-in or key.

## Wire formats

- Wire types live in `types.rs` and are not the shared representation in `ir.rs`.
- A request is read field by field through `Fields`: what nobody takes is named in a note.
- JSON that is passed on, such as tool schemas and tool inputs, stays `RawValue`: `Value` changes key order and number formatting.
- Serialization order is field order, and reordering fields breaks prompt caches. Never serialize from a `HashMap`.
- What goes to a vendor unchanged is never serialized again.
- No `#[serde(untagged)]`; its errors are useless.

## Tests

- Unit tests are in `#[cfg(test)] mod tests` at the bottom of the file, or in `foo/tests.rs` when they need room.
- Tests in `proto/tests` use only its public API.
- Test names state the behaviour, without a `test_` prefix.
- Pin translated output with `insta` snapshots and read the diff. Do not write large expected strings by hand.
- Fixtures are sanitized. Say in their `README.md` where they come from.
- No external network. Vendors are local fake servers.
- Use a paused clock instead of real sleeps where the code allows it.
