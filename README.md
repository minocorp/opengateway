# OpenGateway

A personal LLM gateway. Register your subscriptions, API keys and local models once on one server, then use every model from Claude Code, Codex and other clients on any of your machines.

```
Claude Code ─┐                               ┌─ Claude subscriptions, Anthropic API keys
Codex       ─┼─▶ OpenGateway (your server) ──┼─ ChatGPT subscriptions, OpenAI API keys
opencode    ─┤                               ├─ GLM Coding Plan, Kimi Code
pi, …       ─┘                               └─ Ollama, LM Studio, vLLM, any compatible endpoint
```

- Speaks Anthropic Messages, OpenAI Responses, OpenAI Chat Completions and native Google Gemini (`/v1beta/models/{model}:generateContent`, `:streamGenerateContent`, `:countTokens`), plus decision APIs (`/v1/systemone`, `/v1/decisions`, `/v1beta/decisions`).
- Routes multimodal inputs and outputs (images, documents, audio, video), Embeddings (`/v1/embeddings`, Gemini `:embedContent`/`:batchEmbedContents`), Image generation/edits, Audio TTS/STT, async Video jobs (`/v1/videos*`, Gemini `:predictLongRunning` + `operations/*`), Files (`/v1/files*`, `/upload/v1beta/files`), Gemini Context Cache (`/v1beta/cachedContents*`), and Realtime/Live WebSockets (`/v1/realtime`, Gemini `BidiGenerateContent`).
- Picks an account for you and keeps conversations and stateful resources (files, video jobs, context caches) pinned to the creating account so prompt caches and resource references stay valid.
- Moves to the next account on usage limits, credential errors, or (when another account is healthy) pre-first-byte `502`/`503`/`529` responses, with optional explicit `[fallbacks]` chains.
- Includes optional exact response caching (`cache.db`), per-key policies (models, billing, RPM/TPM, daily/monthly budgets, expiry), API vs subscription cost accounting, Prometheus `/metrics`, and OpenTelemetry OTLP/HTTP JSON export.
- Translates symmetrically between Messages, Responses, Chat Completions and Gemini APIs.

> [!WARNING]
> Using subscription credentials (Claude, ChatGPT, GLM Coding Plan, Kimi Code) through a gateway may break the provider's terms and can lead to account suspension. API keys are the sanctioned path. You are responsible for how you use OpenGateway.

## Design rules

- **Preserve when compatible, adapt deterministically when needed.** Same-API requests to a compatible upstream pass through byte for byte except credentials, vendor-private headers and `model`. Otherwise OpenGateway adapts the request: it translates between APIs, removes client identity preambles an upstream rejects and drops soft capabilities an upstream lacks. Adaptation is deterministic, so prompt caches stay warm.
- **Visible decisions.** Every response carries `x-opengateway-account` and `x-opengateway-reason`, any adaptation is reported in `x-opengateway-note`, and every request is logged.
- **Moves on only when an account can't serve.** When an upstream reports a usage limit, or an account's credentials expire or are still rejected after a refresh, OpenGateway retries on the next account. Every other error goes back to the client, which retries.
- **No idle background traffic.** OpenGateway sends no keep-alives, idle polling or retries. It contacts upstreams on its own only when you ask (model or quota refresh) or to lazily read quota (throttled) after forwarded traffic on pull-only subscription accounts.

## Install

**Docker** (Linux, amd64 and arm64). Publish the port only on an address your devices reach, such as a Tailscale IP:

```sh
docker run -d --name opengateway --restart unless-stopped \
  -p 100.64.0.2:8787:8787 -v opengateway:/data ghcr.io/minocorp/opengateway
docker exec -it opengateway opengateway          # management TUI
```

**Binary** for Linux (`x86_64` or `aarch64`, static) and macOS (`aarch64`) from [releases](https://github.com/minocorp/opengateway/releases):

```sh
curl -fsSLO https://github.com/minocorp/opengateway/releases/latest/download/opengateway-x86_64-unknown-linux-musl.tar.gz
gh attestation verify opengateway-x86_64-unknown-linux-musl.tar.gz --repo minocorp/opengateway
tar -xzf opengateway-x86_64-unknown-linux-musl.tar.gz opengateway && install opengateway ~/.local/bin/
```

**From source** with Rust 1.100 (and Node 24 + pnpm to embed the admin UI):

```sh
pnpm --dir ui install --frozen-lockfile && pnpm --dir ui build
OPENGATEWAY_REQUIRE_UI=1 cargo install --locked --path crates/opengateway
```

## Quick start

On the server (for example a home machine reachable over Tailscale):

```sh
opengateway serve --listen 100.64.0.2:8787
```

In another shell on the same server:

```sh
opengateway account add anthropic --method oauth     # Claude subscription
opengateway account add openai --method codex        # ChatGPT subscription
opengateway account add openai --method key          # OpenAI API key (prompted, never a flag)
opengateway account add custom --url http://localhost:11434 --api chat --name ollama
opengateway key create macbook                       # prints a client key and ready-to-paste settings
```

Paste the printed settings on each device. Nothing is installed on the clients.

In Docker, prefix these with `docker exec -it opengateway` and give `opengateway key create` the address clients use, since the container only knows its own: `--url http://100.64.0.2:8787`.

### Running as a service

Without Docker, run OpenGateway as a systemd user service so the CLI and the server share `~/.opengateway`. Save as `~/.config/systemd/user/opengateway.service`:

```ini
[Unit]
Description=OpenGateway

[Service]
ExecStart=%h/.local/bin/opengateway serve --listen 100.64.0.2:8787
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now opengateway
loginctl enable-linger       # keep it running after you log out
```

## Accounts

| Provider | Method | What it is | Billing |
|---|---|---|---|
| `openai` | `siwc` | Sign in with ChatGPT | subscription |
| | `codex` | Codex login (device code) | subscription |
| | `key` | API key | pay as you go |
| `anthropic` | `oauth` | Claude subscription login | subscription |
| | `setup-token` | token from `claude setup-token` | subscription |
| | `key` | API key | pay as you go |
| `copilot` | `oauth` | GitHub Copilot (device code) | subscription |
| `devin` | `oauth` | Devin subscription login | subscription |
| | `token` | session token from `devin auth login` | subscription |
| `zai` | `plan` | GLM Coding Plan key | subscription |
| | `key` | API key | pay as you go |
| `moonshot` | `plan` | Kimi Code key | subscription |
| | `key` | Open Platform key | pay as you go |
| `minimax` | `plan` | MiniMax M Plan / Coding Plan key | subscription |
| | `key` | API key | pay as you go |
| `alibaba` | `plan` | Alibaba Cloud Model Studio Coding Plan key | subscription |
| | `key` | DashScope API key | pay as you go |
| `opencode` | `plan` | OpenCode Go key (Console personal or service account key) | subscription |
| | `key` | OpenCode Console key (Zen pay-as-you-go) | pay as you go |
| `openrouter` | `key` | OpenRouter API key | pay as you go |
| `deepseek` | `key` | DeepSeek API key | pay as you go |
| `xai` | `key` | xAI / Grok API key | pay as you go |
| `google` | `key` | Google Gemini API key | pay as you go |
| `mistral` | `key` | Mistral API key | pay as you go |
| `groq` | `key` | Groq API key | pay as you go |
| `cerebras` | `key` | Cerebras API key | pay as you go |
| `fireworks` | `key` | Fireworks API key | pay as you go |
| `together` | `key` | Together API key | pay as you go |
| `typesafe` | `key` | TypeSafe API key (Jev decision models) | pay as you go |
| `cloudflare` | `key` | Cloudflare Workers AI (`account_id:api_token`, Clef decision models) | pay as you go |
| `liquid` | `key` | Liquid AI API key (`d1` decision models) | pay as you go |
| `perplexity` | `key` | Perplexity API key (`pplx-decider` decision models) | pay as you go |
| `custom` | | any Messages, Responses, Chat, System One or Decisions endpoint (Ollama, vLLM, `mlx-decision`, Microsoft Foundry) | subscription |

`opencode` accepts every client API (Messages, Responses, Chat) and relays it as is; OpenCode Console translates for models that speak another API. OpenGateway sends `x-opencode-session` with the client's session id, which Go requires. Leave **Use balance** off on the Go page for `opencode plan` keys: with it on, Go bills your balance past a limit instead of refusing, so OpenGateway never sees the limit and does not move to the next account.

`--method` is optional on a terminal; OpenGateway lists the choices. Keys and tokens are read from a hidden prompt or stdin, never from arguments.

`siwc` sends the browser to `http://127.0.0.1:<port>/auth/callback` after sign-in. When the browser runs on the OpenGateway machine, OpenGateway picks that up by itself. Otherwise the page fails to load: paste its address into OpenGateway instead. This works in Docker too.

## Clients

`opengateway key create <name>` prints these with your server address and key filled in.

**Claude Code**: `~/.claude/settings.json` (environment set here overrides your shell):

```json
{
  "env": {
    "ANTHROPIC_BASE_URL": "http://100.64.0.2:8787",
    "ANTHROPIC_AUTH_TOKEN": "og_…",
    "CLAUDE_CODE_PROMPT_CACHE_TTL": "1h"
  }
}
```

**Codex**: `~/.codex/config.toml`, plus `export OPENGATEWAY_API_KEY=og_…`:

```toml
model_provider = "opengateway"

[model_providers.opengateway]
name = "OpenGateway"
base_url = "http://100.64.0.2:8787/v1"
wire_api = "responses"
env_key = "OPENGATEWAY_API_KEY"
model_catalog_url = "http://100.64.0.2:8787/codex/models"
```

Codex sends hosted tools (`web_search`, `multi_agent`) that only OpenAI understands. OpenGateway drops them, with a note, when it translates a request to another API. Upstreams that speak Responses themselves (OpenCode Go, custom endpoints) get them as sent, so for their models add `~/.codex/no-web-search.config.toml` and run `codex -p no-web-search -m <model>`:

```toml
model_provider = "opengateway"
web_search = "disabled"

[features]
multi_agent = false
```

**Gemini SDK (`@google/genai`, `google-genai`)**:

```sh
export GOOGLE_GEMINI_BASE_URL=http://100.64.0.2:8787
export GEMINI_API_KEY=og_…
```

**opencode, pi and others**: point an OpenAI-compatible provider at `http://<server>/v1` with the key.

## Choosing models

Use the upstream model id, optionally with a billing suffix:

| Name | Uses |
|---|---|
| `gpt-6.1-sol` | any account serving it, subscriptions first |
| `gpt-6.1-sol:sub` | subscription accounts only |
| `gpt-6.1-sol:api` | API key accounts only |

Put a reasoning effort (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`) before the billing suffix to set it for clients that cannot, as in `gpt-6.1-sol:high` or `gpt-6.1-sol:high:sub`. A request whose body asks for a different effort is rejected.

For each request, OpenGateway keeps the account already used by the conversation. Otherwise it picks subscriptions before API keys, and among those the account whose usage window resets soonest. Clients identify conversations with their own session headers; requests without one are not pinned.

Model capabilities come from the upstreams' model lists. Fill gaps in `~/.opengateway/catalog.override.toml`, keyed by provider or account name, then run `opengateway model refresh`:

```toml
[zai."glm-5.3"]
context = 200000
max_output = 32000
```

## Gateway configuration (`gateway.toml`)

Optional settings live in `~/.opengateway/gateway.toml` (all defaults are secure out of the box):

```toml
[cache]
# "deterministic" (default): caches Embeddings/Decisions and generation when temperature == 0
# or when the client sends `x-opengateway-cache: on`. Set "off" or "all" if needed.
mode = "deterministic"
# "key" (default): isolates cached responses per client key. Set "shared" for single-user reuse.
scope = "key"
max_mb = 512
default_ttl_secs = 3600
embeddings_ttl_secs = 604800
decision_ttl_secs = 86400

[reliability]
# Retry once on another healthy account when upstream returns 502/503/529 before first byte.
retry_5xx_pre_first_byte = true

[fallbacks]
# Explicit ordered fallbacks used only when all accounts for a model are limited or unavailable.
"claude-sonnet-4-6" = ["gpt-5.4", "gemini-2.5-pro"]

[metrics]
enabled = true
# Authenticated by default: present the admin token or a dedicated token via `Authorization: Bearer`.
# Set `allow_unauthenticated = true` only on trusted private networks.
allow_unauthenticated = false

[telemetry]
# Standard OTEL_EXPORTER_OTLP_ENDPOINT / OTEL_EXPORTER_OTLP_HEADERS / OTEL_SERVICE_NAME env vars
# are also respected. Exports GenAI semantic convention traces & metrics over OTLP/HTTP JSON.
otlp_endpoint = "http://127.0.0.1:4318"
service_name = "opengateway"
```

Clients can control caching per request with RFC 9111 `Cache-Control: no-store` / `no-cache`, `x-opengateway-cache: on|off|bypass`, and `x-opengateway-cache-ttl: <seconds>`. Responses report `x-opengateway-cache: HIT|MISS|BYPASS` and `x-opengateway-model` when a fallback model served the request.

## Management

```
opengateway serve [--listen <addr>]            # default 127.0.0.1:8787; GET /healthz needs no key
opengateway account add | login | list | show | rename | disable | enable | unblock | usage | remove
opengateway key create <name> [--models claude-*,gpt-*] [--billing sub|api] [--rpm N] [--tpm N] [--daily-budget USD] [--monthly-budget USD] [--expires 30d]
opengateway key update <name> [--models ...] [--billing sub|api|any] [--rpm N] [--tpm N] [--daily-budget USD] [--monthly-budget USD] [--expires 30d|none] [--clear-policy]
opengateway key list | revoke
opengateway model refresh | list | show
opengateway log [--follow] [--filter "account:x status:429"]
opengateway admin token [--rotate]             # token for the admin web page (and /metrics)
opengateway                          # management TUI
```

Running `opengateway` with no command opens the management TUI. It shows accounts with their usage windows and reset times, keys, models with per-account support, and a live request log. It runs over SSH and copies with OSC 52.

### Admin web page

Where a terminal is awkward, as in Kubernetes, open `http://<OpenGateway address>/admin` in a browser. It is on the same port as the API.

- **Overview** charts each provider's pooled quota with its reset times, and token usage for the chosen period against the one before, with the top models. Quota history starts with the first reading; OpenGateway saves one whenever a response reports a change.
- **Traffic** breaks requests and tokens down by model, account, key or API, with cache hit rate, latency percentile bands (`p25`/`p50`/`p95`/`p99`) and a weekday-by-hour heatmap.
- **Logs** streams live requests with the same search as `opengateway log --filter`, a slide-over inspector per request, and a full session waterfall page showing cache reads and mid-session account switches.
- **Accounts**, **Models** and **Keys** let you add accounts and sign in to them, rename or remove them, inspect per-billing routing (`:sub` / `:api`), refresh usage and model lists, and create or revoke client keys.
- Press `⌘K` (or `Ctrl+K`) anywhere to jump to a page, account, model or key. Times are in your browser's time zone.
- Sign-ins work from any browser, because the page asks for the code or address you get after signing in.

Sign in with the token from `opengateway admin token` (`docker exec opengateway opengateway admin token`, `kubectl exec <pod> -- opengateway admin token`). The command creates the token on first use and prints the same one after that. `--rotate` replaces it and signs out every browser. Until a token exists the page only explains how to create one.

The page is protected by the token alone. To keep it off the internet while the API is public, block `/admin` at your proxy.

## Data

Everything lives in `~/.opengateway` (or `OPENGATEWAY_HOME`), created with mode 0700:

- `opengateway.db`: accounts, client key hashes and policies, model catalog, resource pins, request metadata log (including TTFT, API cost and subscription estimated value). Request and response bodies are never stored here.
- `cache.db`: separate SQLite WAL database (`0600`) for exact response caching when enabled in `gateway.toml` (disabled by setting `[cache] mode = "off"`).
- `gateway.toml`: optional cache, reliability, fallback, Prometheus metrics and OTLP telemetry configuration.
- `catalog.override.toml`: your catalog and pricing overrides.
- `rewrites.toml`: optional per-provider or per-account request rewrites (`identity`, `system_replace`, `system_prepend`, `tool_replace`, `headers_set`, `headers_remove`).

Client keys are stored as SHA-256 hashes and shown once. Upstream credentials are stored as-is; protect the server with disk encryption.

## Development

See [AGENTS.md](AGENTS.md) for build and test commands and [docs/style/rust.md](docs/style/rust.md) for code style.

## License

[MIT](LICENSE)
