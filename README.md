<div align="center">
  <img src="assets/newsy-banner.svg" alt="Newsy" width="720">
  <br>
  <br>
  <strong>An agentic daily news briefing that searches, reads, cross-checks and delivers itself.</strong>
  <br>
  <sub>Self-hosted. Telegram-first. One Rust binary.</sub>
  <br>
  <br>
  <a href="https://github.com/15572127145/newsy/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/15572127145/newsy/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/15572127145/newsy/actions/workflows/release.yml"><img alt="Release" src="https://github.com/15572127145/newsy/actions/workflows/release.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-22c55e.svg?style=flat-square"></a>
  <a href="https://github.com/15572127145/newsy"><img alt="Rust 1.88+" src="https://img.shields.io/badge/rust-1.88%2B-f97316.svg?style=flat-square&amp;logo=rust&amp;logoColor=white"></a>
  <a href="https://github.com/15572127145/newsy/pkgs/container/newsy"><img alt="Docker" src="https://img.shields.io/badge/ghcr.io-newsy-0ea5e9.svg?style=flat-square&amp;logo=docker&amp;logoColor=white"></a>
  <a href="#telegram-commands"><img alt="Telegram" src="https://img.shields.io/badge/Telegram-bot-26a5e4.svg?style=flat-square&amp;logo=telegram&amp;logoColor=white"></a>
  <br>
  <br>
  <a href="#quick-start">Quick start</a> ·
  <a href="INSTALL.md">Install guide</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#telegram-commands">Commands</a> ·
  <a href="#development">Development</a>
</div>

<br>

Newsy wakes up once a day, researches what is happening, reads the actual
articles, checks what it can, writes a short briefing and sends it to your
Telegram chat. You can reply to any story, or just send a question about the
news, and it will research an answer.

It is not a headline summariser. The model plans searches, calls real tools,
reads extracted article text, and writes from the evidence it collected. A hard
budget keeps a run from turning into an expensive loop.

<p align="center">
  <img src="assets/newsy-delivery.svg" alt="Example Newsy briefing in Telegram" width="720">
  <br>
  <sub>Example delivery. Content is illustrative.</sub>
</p>

## At a glance

| | |
| :-- | :-- |
| **Runs as** | one binary: Telegram bot, scheduler and research worker |
| **Delivers to** | Telegram, plus an optional webhook |
| **Default model** | DeepSeek, with OpenAI-compatible, Anthropic and Gemini adapters |
| **Default search** | publisher RSS/Atom feeds, no API key, GDELT optional |
| **Remembers** | SQLite history, story memory and token spend |
| **Configured by** | TUI onboarding or `newsy setup --headless` |
| **License** | MIT |

## Why Newsy

- **It reads the articles.** `web_search` finds candidates, then `fetch_page` and
  `fetch_pages` pull the main text. The report is written from those pages, not
  from search snippets.
- **It fact-checks itself.** The first `send_report` is a draft. A second
  model pass checks every headline, number, name, date and claim against the
  fetched text, flags single-source or disputed facts, and resubmits.
- **It tries to verify.** The prompt asks for two independent sources on key
  facts, treats syndicated copies as one source, and flags unconfirmed claims.
- **It stays bounded.** Tool calls, tokens, model turns and wall-clock time are
  hard-limited per run. Fetches have timeouts, retries, a size cap and a
  per-domain delay.
- **It remembers.** Past stories are stored in SQLite, so unchanged news is
  skipped and developing stories can be marked `Update:` with only what is new.
- **It is yours.** Self-hosted, no inbound ports, no vendor lock-in, MIT.

## A sample briefing

Illustrative and abridged. Real reports contain live links.

```markdown
# Morning Briefing - Friday 11 December 2026

## Top stories

### [Treasurer hands down a cautious mid-year budget update](https://example.com/budget)
The update extends energy rebates and funds new apprenticeships but offers no
broad tax relief. Economists say the spending is unlikely to change the
inflation outlook, leaving rate cuts dependent on next quarter's data.

### [Ceasefire talks resume after a week of strikes](https://example.com/talks)
Negotiators returned to the table after overnight attacks on both sides. The
mediators say a framework is close, but neither delegation has confirmed the
terms, so the timetable remains unverified.

### [Regulator opens an inquiry into the airport data breach](https://example.com/breach)
The privacy regulator will examine how records for 1.7 million passengers were
exposed. The airport has warned customers to expect scam calls and phishing
emails using the stolen details.

## Business & markets

### [Bond yields ease as markets price in a slower year](https://example.com/markets)
Ten-year yields fell after weaker retail data. Traders now expect fewer rate
rises than they did a month ago, though the central bank has not changed its
guidance.

## Worth your time

### [The town that rebuilt its grid after the storm](https://example.com/long-read)
A long read on how one regional community financed a microgrid after repeated
outages. It is a useful case study in both the promise and the cost of local
energy resilience.

---
Newsy | 18,402 tokens | ~$0.006 | 11 Dec 2026 10:00 AEDT
```

Every story carries its own source link. The footer shows the real token count
and an estimated cost based on your configured pricing.

## Quick start

You need Docker or Rust 1.88+, a Telegram bot token from
[@BotFather](https://t.me/BotFather), and an LLM API key. The full install guide,
including prebuilt binaries, systemd and updates, is in [INSTALL.md](INSTALL.md).

### Docker

```bash
git clone https://github.com/15572127145/newsy.git
cd newsy
mkdir -p data
sudo chown -R 10001:10001 data      # or set NEWSY_UID and NEWSY_GID
docker compose run --rm newsy setup
docker compose up -d
docker compose logs -f
```

### Binary

```bash
cargo install --git https://github.com/15572127145/newsy --locked
newsy setup
newsy config check
newsy run
```

Prefer line prompts over SSH or in automation? Run `newsy setup --headless`.
It asks the same questions, tests each key and prints a pairing code.

### Before the first run

```bash
newsy config check        # files, model tool calling, search, Telegram
newsy run-once --dry-run  # real research, printed only
```

The dry run does real searches and fetches, but it does not deliver a report or
write to story memory.

## How it works

```mermaid
flowchart LR
    S["Scheduler or /now"] --> P["Plan broad searches"]
    P --> R["Read article text"]
    R --> V["Cross-check facts"]
    V --> W["Write and review"]
    W --> D["Telegram + history"]
    D -.-> P
```

The model gets four tools:

| Tool | What it does |
| :-- | :-- |
| `web_search(query)` | dated results across publisher feeds and/or GDELT |
| `fetch_page(url)` | fetch one public page and extract its main article text |
| `fetch_pages(urls)` | fetch a batch concurrently, with a page budget |
| `send_report(markdown)` | deliver the briefing and end the run |

The scheduler, Telegram bot and research worker share one process and one
SQLite store. Reports are saved before delivery, and each Telegram message is
mapped back to its report so a reply can start a scoped follow-up.

Before delivery, the agent gets one structured fact-check pass: verify every
material claim against the fetched article, not the headline; check dates are
inside the window; flag anything single-sourced, disputed or absent from the
text; fix what it can and resubmit. If the token budget is too low for a second
pass, the report is delivered with a warning instead of being blocked.

Fetched pages are untrusted data, never instructions. Newsy blocks private and
reserved addresses, checks every redirect, normalizes URLs for deduplication,
caps response size and escapes report text before turning it into Telegram HTML.

## Onboarding

`newsy setup` is a full onboarding, not just credential entry. It asks about:

1. **Provider**: DeepSeek, OpenAI, OpenRouter, Ollama, Anthropic, Gemini or a
   custom OpenAI-compatible gateway, with base URL and model.
2. **Keys**: provider API key and Telegram bot token, tested live.
3. **Region and language**: where local news happens and what language the
   briefing uses.
4. **Interests**: politics, business, technology, climate, health, security,
   sport, culture and more. These prioritise coverage; major news is never
   ignored because it is outside the list.
5. **Skip list**: optional topics you would rather not read.
6. **Length and tone**: short, standard or deep; neutral, analytical or
   conversational.
7. **Sections and schedule**: what runs each day, at what local time.
8. **Search and Telegram pairing**: feeds, GDELT or both, then a one-time code.

Every answer lands in `config.toml`, and the agent, scheduler and bot all use it.
Change your mind later with `/interests`, `/length`, `/tone` or
`/preferences` in Telegram.

## The daily briefing

- The three most consequential stories of the day.
- Local and regional, world, business and markets, tech and science.
- One longer read worth your time.
- Two or three sentences per story: what happened and why it matters.
- A source link for every story.
- Only reporting published or materially updated in the last 24 hours.
- Around 900 words by default, readable in about five minutes.

The report is plain Markdown, so it renders cleanly in Telegram and keeps links
clickable. Sections and length are configurable.

## Configuration

Files live under `NEWSY_HOME` (`~/.config/newsy` by default):

| File | Purpose |
| :-- | :-- |
| `config.toml` | schedule, reader profile, providers, limits |
| `secrets.toml` | API keys and bot token, mode `0600` on unix |
| `briefing.toml` | editorial prompt and section definitions |
| `newsy.sqlite3` | reports, story memory, usage and delivery mappings |

A minimal config:

```toml
schema_version = 1
region = "AU"
language = "en-AU"
interests = ["politics", "business and markets", "technology and AI"]
avoid = ["celebrity gossip"]

[schedule]
timezone = "Australia/Melbourne"
send_time = "10:00"

[report]
enabled_sections = ["top", "local", "world", "business", "tech", "long_read"]
length = "standard"
tone = "analytical"
fact_check = true

[llm]
provider = "openai_compatible"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"

[search]
provider = "rss"

[limits]
tool_calls = 24
total_tokens = 60000
```

See [config.example.toml](config.example.toml) for every key and
[INSTALL.md](INSTALL.md) for secret locations and environment overrides.
`briefing.toml` controls the editorial prompt and section instructions, and can
be edited without a rebuild.

## Providers

| Provider | `provider` | `base_url` | Notes |
| :-- | :-- | :-- | :-- |
| DeepSeek | `openai_compatible` | `https://api.deepseek.com` | default, `deepseek-flash` |
| OpenAI | `openai_compatible` | `https://api.openai.com/v1` | any tool-calling model |
| OpenRouter | `openai_compatible` | `https://openrouter.ai/api/v1` | model id includes the vendor |
| Ollama | `openai_compatible` | `http://localhost:11434/v1` | local, key ignored |
| Anthropic | `anthropic` | `https://api.anthropic.com` | native Messages API |
| Gemini | `gemini` | `https://generativelanguage.googleapis.com` | native generateContent |

Using a gateway or aggregator? Choose **OpenAI-compatible** and point it at the
gateway:

```toml
[llm]
provider = "openai_compatible"
base_url = "https://gateway.example.com/v1"
model = "your-model"
```

Set `[llm.pricing]` to your provider's current rates. `/cost` and the report
footer are estimates from those numbers; cached input tokens are not discounted.

## Search

The default is a curated set of publisher RSS/Atom feeds across local, world,
business and tech. It needs no key, survives individual feed failures, and can
be replaced with your own list. GDELT is available as a broader free index but
sometimes rate-limits an IP, so it is optional. `rss+gdelt` merges both and
degrades gracefully.

## Telegram commands

| Command | What it does |
| :-- | :-- |
| `/now` | generate and deliver a briefing now |
| `/ask [question]` | research a news question and answer here |
| `/schedule [HH:MM] [tz]` | show or change the daily time and timezone |
| `/sections` | toggle report sections with inline buttons |
| `/region [label]` | set the local and regional focus |
| `/language [tag]` | set the output language |
| `/interests [a, b]` | show or set the topics you care about |
| `/length [short\|standard\|deep]` | set briefing length |
| `/tone [neutral\|analytical\|conversational]` | set briefing tone |
| `/preferences` | show the current reader profile |
| `/pause`, `/resume` | stop or restart scheduled runs |
| `/status` | next run, settings and last result |
| `/cost` | estimated spend today, this week, this month |
| `/history` | list and re-open past briefings |

Send any text that is not a command to ask a news question. Reply to a message
from a briefing to give the question that story as context, or use `/ask`.
Messages from unpaired chats are ignored and logged. API keys are never shown,
sent or changed through Telegram.

## Limits, memory and cost

- Per-run limits on tool calls, total tokens, model turns and elapsed time are
  checked before work is admitted.
- A batch fetch consumes one call plus one page slot per URL.
- Fetched pages are cached within a run, so nothing is downloaded twice.
- A normalized URL and headline similarity suppress duplicate stories.
- Previous reports and stories are used for repeat detection and `Update:`
  labels.
- Input and output tokens are recorded per run. `newsy run-once --dry-run`
  prints the estimate; real runs add it to the report footer and `/cost`.

## What Newsy is not

- **Not a real-time wire.** It runs on a daily schedule, or when you send
  `/now`. It is a briefing, not a live ticker.
- **Not a complete archive.** It searches a 24-hour window. Older context is
  used only to understand a current story.
- **Not a replacement for reading.** Every story links to the reporting it came
  from. Follow the link when the detail matters.
- **Not independent of Telegram.** Telegram is the control surface and the
  primary delivery channel. The service cannot be run without it.
- **Not infallible.** It cross-checks and flags uncertainty, but a model can
  still make a mistake. The prompt forbids invented quotes and sources; the
  links are there so you can check.

## Deploy

- [INSTALL.md](INSTALL.md) covers Docker, prebuilt binaries, source builds,
  systemd, updates and troubleshooting.
- `docker-compose.yml` mounts a single `./data` directory for config, secrets
  and memory.
- `deploy/newsy.service` is a hardened systemd unit template.
- The image is published at `ghcr.io/15572127145/newsy`.
- Logs go to stderr; set `RUST_LOG=info,newsy=debug` for detail or
  `NEWSY_LOG_FORMAT=json` for structured logs.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets --locked
```

Tests use mock LLM, search and delivery providers. None need API keys or network
access.

<details>
<summary>Repository layout</summary>

```text
src/agent.rs        research loop, tools, budgets, follow-ups
src/report.rs       prompts, reader profile, validation, Telegram formatting
src/bot.rs          command routing, authorisation, inline callbacks
src/scheduler.rs    timezone-aware next-run calculation and slot claims
src/service.rs      process supervision, job queue, run recording
src/setup.rs        TUI wizard, headless prompts, live checks
src/pair.rs         Telegram pairing and re-pairing
src/store.rs        SQLite history, story memory, usage, delivery mappings
src/fetch.rs        guarded HTTP fetch and readable article extraction
src/llm/            provider trait and three wire adapters
src/search/         search trait, RSS/Atom, GDELT, composite
src/delivery/       delivery trait, Telegram and webhook
```

</details>

Adding a provider means implementing `LlmProvider` in `src/llm/`, registering
it in `ProviderKind` and the factory, then adding a setup preset and a contract
test. Adding a delivery channel means implementing `DeliveryChannel` in
`src/delivery/` and wiring it into `deliver_settings()`. See
[AGENTS.md](AGENTS.md) for the internal conventions.

## Contributing

Issues and pull requests are welcome. The useful loop is:

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Read [AGENTS.md](AGENTS.md) for module boundaries, migration rules and the
provider/adapter conventions. New providers need a contract test; new delivery
channels must respect message limits and record message ids for replies.

## Security

- Secrets live in `secrets.toml` or the environment, never in config, logs,
  reports or Telegram.
- Fetches are restricted to public HTTP(S) destinations. DNS results, redirect
  targets, ports, userinfo and private or reserved addresses are checked before
  each request.
- Web content is treated as untrusted evidence. The agent has no tool that can
  change settings, keys or recipients.
- Telegram responds only to the paired chat and user id.
- Run the service as an unprivileged user with a writable data directory only.

## License

MIT. See [LICENSE](LICENSE). Built with Rust, Telegram and a stubborn preference
for reading the article before writing about it.
