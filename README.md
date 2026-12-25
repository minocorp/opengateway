# OpenGateway

All your Claude and ChatGPT plans work as one. When one is used up, hangs or is signed out, Claude Code and Codex go on with the next.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/home-dark.png">
  <img src="docs/home-light.png" width="880" alt="The page of OpenGateway: everything is running, two of four plans are used up, and their work went on with the other two.">
</picture>

## Start

On your server, with Docker:

```sh
curl -fsSL https://raw.githubusercontent.com/minocorp/opengateway/main/up | sh
```

It prints a link. Open it and add your plans, then paste the line the page shows on every computer with Claude Code or Codex.

The same command updates OpenGateway and keeps everything. For a new link: `docker exec opengateway opengateway`

> [!WARNING]
> Anthropic made plan sign-ins for its own programs and does not say whether you may keep one on your own server; OpenAI does not allow getting around its limits. A vendor can close an account. Only use plans of your own, for yourself. API keys are the sanctioned way.

## Who answers

1. A plan that has the model you asked for. Of several, the one that already knows the conversation, then the one whose week ends first.
2. A plan of another vendor, with its own model. The answer says which model it is, and the next request goes back as soon as it can.
3. A key that is paid per use.

A request that no account can answer yet waits up to four minutes. After that the agent prints until when, and stops.

A Claude plan answers Claude Code and nothing else. Other programs that ask for a Claude model get another plan that has it, or your Anthropic key.

## Good to know

- **Other programs.** The page makes a key for them. They can speak the Anthropic Messages API (`<address>`) or the OpenAI Responses API (`<address>/v1`).
- **From outside.** Put an HTTPS proxy in front. The owner's page is everything under `/admin`; computers need only `/v1` and `/join`.
- **Without Docker.** Take the program from the [releases](https://github.com/minocorp/opengateway/releases) and run `opengateway serve --listen <address>:8787`. `gh attestation verify <file> --repo minocorp/opengateway` tells whether it was built here.
- **On the server.** `opengateway` says what is happening and prints a new link, `opengateway log` tells what happened, `opengateway log codex` only what has that word.
- **Data.** The volume `opengateway` (or `~/.opengateway`) holds `accounts.db` with your sign-ins, as they are, and `history.db`, which you may delete. What you ask and what is answered is never stored.

## Development

[AGENTS.md](AGENTS.md) has the commands and the rules, [docs/style/rust.md](docs/style/rust.md) the style.

[MIT](LICENSE)
