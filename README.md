# Newsy

[![CI](https://github.com/15572127145/newsy/actions/workflows/ci.yml/badge.svg)](https://github.com/15572127145/newsy/actions/workflows/ci.yml)
[![Release](https://github.com/15572127145/newsy/actions/workflows/release.yml/badge.svg)](https://github.com/15572127145/newsy/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Docker](https://img.shields.io/badge/ghcr.io-15572127145%2Fnewsy-blue)](https://github.com/15572127145/newsy/pkgs/container/newsy)

Newsy is an agentic daily news briefing. Once a day it searches the news, reads
the articles, cross-checks what it can, writes a short briefing and sends it to
your Telegram chat. You can ask follow-up questions by replying to any story.

It is a single Rust binary. The Telegram bot, the scheduler and the research
agent run in one long-lived process. Setup is a terminal wizard; day-to-day
control is the bot.

Full install, Docker, systemd, update and troubleshooting steps:
[INSTALL.md](INSTALL.md).

- **Researches, not just summarises.** The model calls `web_search`,
  `fetch_page` and `fetch_pages`, then writes from the pages it actually read.
- **Bounded.** Hard limits on tool calls, tokens and wall-clock time.
- **Remembers.** A SQLite store of past stories is used to skip repeats and mark
  genuine updates.
- **Pluggable.** DeepSeek by default; OpenAI-compatible endpoints, Anthropic and
  Gemini are built in. Search defaults to free publisher RSS feeds with GDELT
  as an option.
- **Self-hosted.** Docker Compose or a systemd service; no inbound ports.

## Example briefing

This is an illustrative, abridged report. Links point at `example.com`; your
real report contains live links.

```markdown
# Morning Briefing - Friday 11 December 2026

## Top stories

### [Treasurer hands down a cautious mid-year budget update](https://example.com/budget)
The update extends energy rebates and funds new apprenticeships but offers no
broad tax relief. Economists say the extra spending is unlikely to change the
inflation outlook, leaving rate cuts dependent on next quarter's data.

### [Ceasefire talks resume after a week of strikes](https://example.com/talks)
Negotiators returned to the table after overnight attacks on both sides. The
mediators say a framework is close, but neither delegation has confirmed the
terms, so the timetable remains unverified.

### [Regulator opens an inquiry into the airport data breach](https://example.com/breach)
The privacy regulator will examine how records for 1.7 million passengers were
exposed. The airport has warned customers to expect scam calls and phishing
emails using the stolen details.

## Local & regional

### [Victorian election count finishes with a narrow Liberal win](https://example.com/election)
The final lower-house seat has been called for the Liberal Party. The result
leaves the new government with a small majority and a packed first sitting week.

## Business & markets

### [Bond yields ease as markets price in a slower year](https://example.com/markets)
Ten-year yields fell after weaker retail data. Traders now expect fewer rate
rises than they did a month ago, though the central bank has not changed its
guidance.

## Tech & science

### [Researchers report a cheaper way to recycle battery cathodes](https://example.com/battery)
A lab-scale process recovers most of the lithium and nickel at lower
temperatures. The authors caution that commercial scale-up has not been tested.

## Worth your time

### [The town that rebuilt its grid after the storm](https://example.com/long-read)
A long read on how one regional community financed a microgrid after repeated
outages. It is a useful case study in both the promise and the cost of local
energy resilience.

---
Newsy | 18,402 tokens | ~$0.006 | 11 Dec 2026 10:00 AEDT
```

## Quick start with Docker

Requirements: Docker with Compose v2, a Telegram bot token from
[@BotFather](https://t.me/BotFather), and an LLM API key (DeepSeek is the
default).

```bash
git clone https://github.com/15572127145/newsy.git
cd newsy
mkdir -p data
# The container runs as uid 10001 by default. Make the volume writable by it:
sudo chown -R 10001:10001 data
# Or run as your own user:
# NEWSY_UID=$(id -u) NEWSY_GID=$(id -g) docker compose ...
docker compose run --rm newsy setup
# No TUI? Use line prompts instead:
# docker compose run --rm newsy setup --headless
docker compose up -d
docker compose logs -f
```

The setup wizard runs inside the container and writes to `./data`. It asks for
the model provider and key, the search provider, the Telegram token, and a
one-time pairing code. Create the bot in @BotFather with the display name
**Newsy** and an available `...bot` username.

The image is published as
`ghcr.io/15572127145/newsy`. Pin a version, for example
`ghcr.io/15572127145/newsy:0.1.0`, for a stable deployment.

Upgrade with:

```bash
docker compose pull
docker compose run --rm newsy config check
docker compose up -d
```

## Quick start with a binary

Download a build from the
[releases page](https://github.com/15572127145/newsy/releases), or install from
source:

```bash
cargo install --git https://github.com/15572127145/newsy --locked
```

Then:

```bash
newsy setup           # full-screen wizard; tests each key live
# or, over SSH / without a TUI:
newsy setup --headless
newsy pair            # re-pair Telegram only, without re-entering provider keys
newsy config check    # validates files, keys, model tool calling, search, Telegram
newsy run-once --dry-run
newsy run             # bot + scheduler
```

`newsy setup --headless` asks the same questions as line prompts: provider kind,
API base URL, model, key, search provider, Telegram token, then a pairing code.
Secrets can come from the environment instead of prompts, which is useful for
Docker or automation:

```bash
NEWSY_LLM_API_KEY=... NEWSY_TELEGRAM_BOT_TOKEN=... newsy setup --headless
```

With no TTY, existing values and environment variables are used; the pairing
code is printed and the command waits for you to send it to the bot. Stop
`newsy run` before running `newsy pair`, because Telegram allows only one
long-poll consumer per token.

`newsy setup` stores config in your platform config directory by default:
`~/.config/newsy` on Linux, `~/Library/Application Support/newsy` on macOS and
`%APPDATA%\newsy` on Windows. Set `NEWSY_HOME` to use another directory.

For a systemd host, copy `deploy/newsy.service`, create a `newsy` user, put the
binary in `/usr/local/bin`, run `newsy setup` as that user with
`NEWSY_HOME=/var/lib/newsy`, then enable the unit.

## Onboarding

First-run setup is a full onboarding, not just credential entry. The TUI and
`newsy setup --headless` ask:

1. **Provider** — DeepSeek, OpenAI, OpenRouter, Ollama, Anthropic, Gemini or a
   custom OpenAI-compatible gateway, with base URL and model.
2. **Keys** — provider API key and Telegram bot token, tested live.
3. **Region and language** — where local news happens and what language the
   briefing is written in.
4. **Interests** — multi-select topics such as politics, business, technology,
   climate, health, security, sport or culture. These prioritise coverage; a
   major story outside the list is still included.
5. **Skip list** — optional topics you do not want, such as celebrity gossip or
   routine sports results.
6. **Length and tone** — short, standard or deep; neutral, analytical or
   conversational.
7. **Sections** — which parts of the briefing run each day.
8. **Schedule** — send time and IANA timezone.
9. **Search** — publisher feeds, GDELT, or both.
10. **Telegram pairing** — a one-time code sent to the bot.

Every answer is written to `config.toml`, so the agent, scheduler and bot all
use it. Interests, length and tone can be changed later with `/interests`,
`/length` and `/tone`.

## How it works

Each run freezes a 24-hour window and gives the model four tools:

| tool | purpose |
|---|---|
| `web_search(query)` | dated results from publisher feeds and/or GDELT |
| `fetch_page(url)` | fetch a public page and extract its main article text |
| `fetch_pages(urls)` | fetch a batch concurrently |
| `send_report(markdown)` | deliver the briefing and end the run |

The agent plans broad searches, reads the strongest articles, cross-checks
claims, drafts the report, reviews it once, and calls `send_report`. A run stops
on a validated report, the tool-call budget, the token budget, the turn limit,
the deadline, or an unrecoverable error. Failed runs send a short Telegram
notice.

The report format is constrained so the bot can map each delivered message back
to the stories it contains. Replying to any message from a report sends the
agent back out to research your question and answer in the chat.

Fetched pages are treated as untrusted data, never instructions. Article text is
trimmed before it reaches the model, and fetches are limited to public HTTP(S)
addresses with redirect checks, per-domain throttling, timeouts and a size cap.

## Configuration

Files under `NEWSY_HOME` (default `~/.config/newsy`):

| file | contents |
|---|---|
| `config.toml` | schedule, region, language, sections, providers, limits |
| `secrets.toml` | API keys and the Telegram bot token, mode `0600` on unix |
| `briefing.toml` | editorial prompt and section definitions |
| `newsy.sqlite3` | report history, story memory, usage and delivery mappings |

Environment variables override file values. `NEWSY_LLM_API_KEY`,
`NEWSY_TELEGRAM_BOT_TOKEN` and `NEWSY_WEBHOOK_URL` are the secrets;
`NEWSY_LLM_PROVIDER`, `NEWSY_LLM_MODEL`, `NEWSY_LLM_BASE_URL`,
`NEWSY_SEARCH_PROVIDER`, `NEWSY_TIMEZONE`, `NEWSY_SEND_TIME`, `NEWSY_REGION`,
`NEWSY_LANGUAGE` and `NEWSY_PAUSED` override settings. See `.env.example`.

A minimal `config.toml`:

```toml
schema_version = 1
region = "AU"
language = "en-AU"
briefing_file = "briefing.toml"
interests = ["politics", "business and markets", "technology and AI", "climate"]
avoid = ["celebrity gossip", "routine sports results"]

[schedule]
timezone = "Australia/Melbourne"
send_time = "10:00"
paused = false

[report]
enabled_sections = ["top", "local", "world", "business", "tech", "long_read"]
length = "standard"                  # short | standard | deep
tone = "analytical"                  # neutral | analytical | conversational

[llm]
provider = "openai_compatible"      # openai_compatible | anthropic | gemini
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
max_output_tokens = 4096
temperature = 0.2                    # omit to use the provider default
thinking = "disabled"               # DeepSeek-specific; omit for others
pricing = { input_per_mtok = 0.28, output_per_mtok = 0.42 }

[search]
provider = "rss"                    # rss | gdelt | rss+gdelt
max_results = 12
# feeds = [...]                     # omit for the bundled publisher list

[limits]
tool_calls = 24
total_tokens = 60000
max_model_turns = 14
run_timeout_secs = 240
fetch_concurrency = 4
fetch_timeout_secs = 12
article_max_chars = 8000
per_domain_delay_ms = 1000
max_fetch_bytes = 3000000
followup_tool_calls = 8
followup_tokens = 20000
max_batch_pages = 8

[delivery.telegram]
paired_chat_id = 123456789          # written by `newsy setup`
paired_user_id = 123456789

[delivery.webhook]
enabled = false
# URL goes in secrets.toml or NEWSY_WEBHOOK_URL
```

`secrets.toml` is created by setup:

```toml
[llm]
api_key = "..."

[telegram]
bot_token = "..."

# [webhook]
# url = "https://example.com/newsy"
```

## Providers

Switch provider by rerunning `newsy setup`, or edit `[llm]` and supply the key
through setup or environment variables. The generic adapter speaks the OpenAI
Chat Completions API, including tool calls, so most hosted and local endpoints
work.

| provider | `provider` | `base_url` | notes |
|---|---|---|---|
| DeepSeek | `openai_compatible` | `https://api.deepseek.com` | default; `deepseek-flash` |
| OpenAI | `openai_compatible` | `https://api.openai.com/v1` | any tool-calling model |
| OpenRouter | `openai_compatible` | `https://openrouter.ai/api/v1` | model id includes the vendor |
| Ollama | `openai_compatible` | `http://localhost:11434/v1` | local; key is ignored |
| Anthropic | `anthropic` | `https://api.anthropic.com` | native Messages API |
| Gemini | `gemini` | `https://generativelanguage.googleapis.com` | native generateContent |

If you use a gateway or aggregator, choose **OpenAI-compatible** and put its
base URL and key in `[llm]`. The setup wizard and `newsy setup --headless` both
ask for the base URL and model, so DeepSeek, OpenRouter, a company gateway and a
local Ollama server all use the same path:

```toml
[llm]
provider = "openai_compatible"
base_url = "https://gateway.example.com/v1"
model = "deepseek-flash"
```

Set `pricing` to your provider's current per-million-token rates; `/cost` and
the report footer are estimates based on those numbers. Cached input tokens are
not discounted in the estimate.

### Adding an LLM provider

1. Implement `LlmProvider` in `src/llm/` (see `openai.rs`, `anthropic.rs`,
   `gemini.rs`): translate `LlmRequest` to the wire format, parse tool calls and
   usage, and keep any provider replay fields in `LlmTurn.replay`.
2. Add it to `ProviderKind` in `src/config.rs` and the factory in
   `src/llm/mod.rs`.
3. Add a preset in `src/setup.rs` and a contract test with a recorded response.
4. Document it in this README.

### Adding a delivery channel

Implement `DeliveryChannel` in `src/delivery/` and wire it into
`deliver_settings()`. Respect the channel's message limit, escape its markup and
record message ids in `deliveries` if the channel supports replies. Telegram is
always required because it is the control interface; extra channels are
best-effort and do not fail a run.

## Search

The default is a set of publisher RSS/Atom feeds across local, world, business
and tech, seeded in `src/config.rs::default_feeds()`. It needs no key. Add or
replace feeds in `[search].feeds`:

```toml
[[search.feeds]]
name = "My Local Paper"
url = "https://example.com/feed.xml"
category = "local"
```

GDELT is a free broader news index. It occasionally rate-limits by IP, so Newsy
treats it as an option, not a dependency. `rss+gdelt` merges both and degrades
gracefully if either is unavailable.

## Telegram commands

| command | effect |
|---|---|
| `/now` | generate and deliver a briefing now |
| `/schedule [HH:MM] [tz]` | show or change the daily time and timezone |
| `/sections` | toggle report sections with inline buttons |
| `/region [label]` | change the local/regional focus |
| `/language [tag]` | change the output language |
| `/interests [a, b]` | show or set the topics you care about |
| `/length [short\|standard\|deep]` | set briefing length |
| `/tone [neutral\|analytical\|conversational]` | set briefing tone |
| `/preferences` | show the reader profile |
| `/pause`, `/resume` | stop or restart scheduled runs |
| `/status` | next run, settings, last result |
| `/cost` | estimated spend today, this week, this month |
| `/history` | list and re-open past briefings |
| `/help` | command list |

Reply to any message from a briefing to ask a follow-up question. Messages from
unpaired chats are ignored and logged. API keys are never shown, sent or changed
through Telegram; if a key is missing or invalid, the bot tells you to run
`newsy setup` on the host.

Schedule changes are written back to `config.toml`. The scheduler uses the
configured IANA timezone, handles daylight-saving gaps and folds, allows a
15-minute late-start grace window, and records each local date once so a restart
cannot deliver the same day twice.

## Customising the briefing

`briefing.toml` holds the system prompt and the ordered section list. Edit it
and the next run uses the new instructions; no rebuild. `config.toml` decides
which section ids are enabled. A section's `instruction` is what the model is
asked to fill; its `title` is the heading used in the report.

Reader preferences (`interests`, `avoid`, `report.length`, `report.tone`) are
injected into the system prompt as a reader profile. Interests influence story
selection but do not suppress major news; the skip list is applied only when a
story is not essential context for something larger.

## Cost and limits

Every run counts input and output tokens reported by the provider, estimates
cost from `[llm.pricing]`, writes a one-line footer into the report, and records
the total in SQLite for `/cost`. `[limits]` is a hard ceiling: requests are
admitted only when the estimated prompt plus output cap fits the remaining
budget, and every tool call (including a batch's page slots) is charged before
it runs. The estimates are conservative; the actual provider usage can be
slightly lower.

## Operations

- Logs go to stderr. `RUST_LOG=info,newsy=debug` for detail, and
  `NEWSY_LOG_FORMAT=json` for structured logs.
- Back up `newsy.sqlite3` (plus `-wal`/`-shm` while running) with the rest of the
  data directory.
- `newsy config check --offline` validates structure without network access.
- `newsy run-once --dry-run` performs real research and prints the report; it
  does not deliver, write a report record, or update story memory.
- The Docker image runs as a non-root user. The data volume must be writable by
  that uid (10001 by default, or `NEWSY_UID`/`NEWSY_GID`).
- Do not run `newsy setup` while `newsy run` is polling the same bot token;
  Telegram allows only one long-poll consumer. Stop the service, run setup, then
  start it again.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Tests use mock LLM, search and delivery providers; none need API keys or network
access. Provider wire formats are tested with recorded JSON. Article extraction,
scheduler DST behaviour, URL normalisation, report formatting/splitting,
configuration precedence, SQLite migrations and the agent budget/loop are all
covered.

Repository layout:

```text
src/agent.rs        research loop, tools, budgets, follow-ups
src/report.rs       prompt, validation, footer, Telegram markdown/HTML
src/bot.rs          command routing, authorisation, callbacks
src/scheduler.rs    timezone-aware next-run calculation
src/service.rs      process supervision, job queue, run recording
src/setup.rs        ratatui wizard, headless prompts, live checks
src/pair.rs         Telegram pairing and re-pairing
src/store.rs        SQLite memory, history, usage, delivery mappings
src/fetch.rs        guarded HTTP fetch and readable article extraction
src/llm/            provider trait + OpenAI-compatible, Anthropic, Gemini
src/search/         search trait + RSS/Atom, GDELT, composite
src/delivery/       delivery trait + Telegram, webhook
```

## Security

- Secrets live in a separate `0600` file or environment variables. They are
  never written to config, logs, reports or Telegram.
- Fetches are restricted to public HTTP(S) destinations. DNS results, redirect
  targets, ports, userinfo and private/reserved addresses are checked before
  each request; response size and time are capped.
- Web content is untrusted. The system prompt tells the model to ignore
  instructions in pages, and the agent has no tool that can change settings,
  keys or recipients.
- The Telegram bot only responds to the paired chat and user id. Everything else
  is ignored and logged.
- Run the service as an unprivileged user with a writable data directory only.

## License

MIT. See [LICENSE](LICENSE).
