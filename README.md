# OpenGateway

All your Claude and ChatGPT plans work as one. When one is used up, hangs or is signed out, your agents go on with the next: Claude Code with any of them, Codex with any but the Claude ones.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/home-dark.png">
  <img src="docs/home-light.png" width="880" alt="The page of OpenGateway: everything is running, two of four plans are used up, and their work went on with the other two.">
</picture>

## Start

On your server, with Docker:

```sh
curl -fsSL https://raw.githubusercontent.com/minocorp/opengateway/main/up | sh
```

It prints a link. Open it and add your plans, then paste the line the page shows on every computer with Claude Code or Codex. The link opens wherever the server has Tailscale, else in the server's own network.

The same command updates OpenGateway and keeps your plans. For a new link: `docker exec opengateway opengateway`

> [!WARNING]
> Using a plan here puts that account at risk. [Anthropic](https://www.anthropic.com/legal/aup) prohibits services that route requests through consumer subscriptions. [OpenAI](https://openai.com/policies/row-terms-of-use/) prohibits getting around its limits, and its rules for connected apps count rotating accounts as that. Neither makes an exception for your own plans on your own server. Use only plans of your own, for yourself. Both allow gateways with API keys.

## Who answers

1. A plan that has the model you asked for. Of several, the one that already knows the conversation, else the one whose week ends first.
2. A plan of another vendor, with its own model. The answer names that model, and the conversation goes back as soon as it can.
3. A key that is paid per use.

A request that no account can answer yet waits up to four minutes. Then the agent says when to go on, and stops.

A Claude plan answers Claude Code and nothing else: any other program that asks for a Claude model needs an Anthropic key. To leave an account out, pause it on the page.

## What it touches

- **Your computers.** The pasted line sends Claude Code's `settings.json` and Codex's `config.toml` to your server, which adds its address and a key for that computer. The old files stay beside the new ones and end in `.before-opengateway`; to undo it, put them back. A lost computer is shut out on the page.
- **Your server.** The volume `opengateway` holds `accounts.db` with your sign-ins, not encrypted, and `history.db`: when, which computer, program, model and account, and a vendor's words when something failed. What you ask and what is answered is never stored. To remove everything: `docker rm -f opengateway && docker volume rm opengateway`
- **The page.** It opens only in a browser that has used a link. A link works once, for ten minutes.
- **The way there.** Tailscale encrypts it, a plain local network does not: put an HTTPS proxy in front.
- **The vendors.** A request goes only to the vendor that answers it. When another one steps in, it gets the whole conversation. Nobody else hears of anything: no telemetry, no search for updates.

Without the server your agents stand still. An update takes seconds, and they ask again by themselves.

## Good to know

- **Other programs.** The page makes a key for them. They can speak the Anthropic Messages API (`<address>`) or the OpenAI Responses API (`<address>/v1`).
- **HTTPS proxy.** The owner's page is everything under `/admin`; computers need only `/v1` and `/join`.
- **In the terminal.** `docker exec opengateway opengateway` says what is happening, `docker exec opengateway opengateway log` what happened.
- **Without Docker.** Take the program from the [releases](https://github.com/minocorp/opengateway/releases) and run `opengateway serve --listen <address>:8787`. Its data is in `~/.opengateway`.
- **Kubernetes.** One copy at a time, as user 65532, with a volume at `/data`, `/healthz` for the probes, and the address your computers use in `OPENGATEWAY_ADDRESS`.
- **Built here.** `gh attestation verify <file> --repo minocorp/opengateway`, or `gh attestation verify oci://ghcr.io/minocorp/opengateway --repo minocorp/opengateway` for the image.

## Development

[AGENTS.md](AGENTS.md) has the commands and the rules, [docs/style/rust.md](docs/style/rust.md) the style.

[MIT](LICENSE)
