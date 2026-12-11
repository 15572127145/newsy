# Installing Newsy

Newsy is a single Rust binary. It needs outbound HTTPS to your model provider,
the search sources and Telegram. It does not open any inbound ports.

You need:

- a Telegram bot token from [@BotFather](https://t.me/BotFather)
- an API key for an LLM provider (DeepSeek by default, or any
  OpenAI-compatible gateway, Anthropic, or Gemini)
- Docker, a release binary, or a Rust toolchain

Use the [README](README.md) for how it works and how to extend it. This file is
only installation and operations.

## Option 1: Docker Compose (recommended)

```bash
git clone https://github.com/15572127145/newsy.git
cd newsy
mkdir -p data
```

The image runs as uid/gid `10001` by default. Make the data directory writable by
that user:

```bash
sudo chown -R 10001:10001 data
```

Or run the container as your own user:

```bash
NEWSY_UID=$(id -u) NEWSY_GID=$(id -g) docker compose up -d
```

Run the wizard. This one needs a TTY:

```bash
docker compose run --rm newsy setup
```

If you are on a host without a full-screen terminal, use the line-prompt
version:

```bash
docker compose run --rm newsy setup --headless
```

Start the service:

```bash
docker compose up -d
docker compose logs -f
```

Check it:

```bash
docker compose run --rm newsy config check
docker compose run --rm newsy run-once --dry-run
```

The Compose file uses `ghcr.io/15572127145/newsy:latest`. Pin a release tag in
`docker-compose.yml` for a stable deployment.

### Docker data

Everything lives in `./data` on the host and `/data` in the container:

| path | contents |
|---|---|
| `config.toml` | schedule, region, interests, providers, limits |
| `secrets.toml` | API keys and bot token, mode 0600 |
| `briefing.toml` | editorial prompt and sections |
| `newsy.sqlite3` | reports, memory, usage and delivery mappings |

Do not delete this directory when upgrading. Back it up.

## Option 2: prebuilt binary

Download the archive for your platform from the
[releases page](https://github.com/15572127145/newsy/releases):

| platform | asset |
|---|---|
| Linux x86_64 | `newsy-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple silicon | `newsy-aarch64-apple-darwin.tar.gz` |
| Windows x86_64 | `newsy-x86_64-pc-windows-msvc.tar.gz` |

Verify the checksum next to the archive, then extract:

```bash
tar -xzf newsy-x86_64-unknown-linux-gnu.tar.gz
sudo install -m 0755 newsy /usr/local/bin/newsy
newsy --version
```

On macOS:

```bash
tar -xzf newsy-aarch64-apple-darwin.tar.gz
sudo install -m 0755 newsy /usr/local/bin/newsy
```

On Windows, extract the archive and put `newsy.exe` on your `PATH`, or run it
from the extracted directory.

## Option 3: build from source

Requirements: Rust 1.88 or newer and a C toolchain (needed by the bundled
SQLite). On Debian/Ubuntu:

```bash
sudo apt-get install build-essential pkg-config cmake perl
cargo install --git https://github.com/15572127145/newsy --locked
```

From a clone:

```bash
git clone https://github.com/15572127145/newsy.git
cd newsy
cargo build --release --locked
sudo install -m 0755 target/release/newsy /usr/local/bin/newsy
```

## First-run setup

```bash
newsy setup
```

The wizard asks, in order:

1. model provider: DeepSeek, OpenAI, OpenRouter, Ollama, Anthropic, Gemini or a
   custom OpenAI-compatible endpoint
2. base URL and model
3. API key, tested live
4. region and output language
5. interests (politics, business, technology, climate, health, security, sport,
   culture, and others)
6. topics to skip
7. length and tone
8. report sections
9. daily send time and timezone
10. search provider: publisher feeds, GDELT, or both
11. Telegram bot token
12. a one-time pairing code

Create the bot in @BotFather with the display name **Newsy** and an available
`...bot` username. Send the pairing code to the bot in a private chat. That chat
and user id become the only authorised controller.

To skip the TUI:

```bash
newsy setup --headless
```

It asks the same questions as line prompts and prints a pairing code. For
non-interactive installs, put credentials in `secrets.toml` or the environment
and run it again; it uses those values and still prints a code to pair.

### Using a provider or gateway

For any OpenAI-compatible service:

```toml
[llm]
provider = "openai_compatible"
base_url = "https://gateway.example.com/v1"
model = "your-model"
```

Choose `OpenAI-compatible` in setup and enter that base URL and model. The API
key is the gateway key. Anthropic and Gemini use their native adapters; choose
those provider kinds and their default endpoints.

### Where secrets live

Default data directory:

| OS | path |
|---|---|
| Linux | `~/.config/newsy` |
| macOS | `~/Library/Application Support/newsy` |
| Windows | `%APPDATA%\newsy` |
| Docker | `/data` |

Set `NEWSY_HOME` to use another directory. Credentials go in
`$NEWSY_HOME/secrets.toml`, mode 0600 on unix:

```toml
[llm]
api_key = "..."

[telegram]
bot_token = "123456789:AA..."

# [webhook]
# url = "https://example.com/newsy"
```

Environment variables override the file: `NEWSY_LLM_API_KEY`,
`NEWSY_TELEGRAM_BOT_TOKEN`, `NEWSY_WEBHOOK_URL`. See `.env.example` for all
non-secret overrides.

## Verify before starting

```bash
newsy config check
newsy run-once --dry-run
```

`config check` validates files, checks the model's tool calling, reaches the
search provider and verifies the Telegram bot. `run-once --dry-run` performs
real research and prints the briefing without delivering or updating memory.

A successful dry run should end with a footer like:

```text
Newsy | 18402 tokens | ~$0.006 | 11 Dec 2026 10:00 AEDT
```

## Run as a service

### systemd

```bash
sudo useradd --system --home /var/lib/newsy --shell /usr/sbin/nologin newsy
sudo install -d -o newsy -g newsy -m 0750 /var/lib/newsy
sudo -u newsy NEWSY_HOME=/var/lib/newsy newsy setup
sudo cp deploy/newsy.service /etc/systemd/system/newsy.service
sudo systemctl daemon-reload
sudo systemctl enable --now newsy
sudo journalctl -u newsy -f
```

Edit `deploy/newsy.service` if you use a different user, binary path or data
directory.

### Re-pairing Telegram

```bash
newsy pair
```

Stop `newsy run` first. Telegram allows only one long-poll consumer per bot
token, so pairing while the service is running returns a conflict.

## Day-to-day

```bash
newsy run                 # bot + scheduler
newsy run-once            # deliver one briefing now
newsy run-once --dry-run  # research and print only
newsy config check        # validate everything
```

Bot commands: `/now`, `/ask`, `/schedule`, `/sections`, `/region`, `/language`,
`/interests`, `/length`, `/tone`, `/preferences`, `/pause`, `/resume`,
`/status`, `/cost`, `/history`. Send any question about the news, or reply to a
story to give it context. Reports get one fact-check pass before delivery.

## Updating

Docker:

```bash
docker compose pull
docker compose run --rm newsy config check
docker compose up -d
```

Binary: download the new archive and replace `/usr/local/bin/newsy`, then run
`newsy config check` and restart the service.

Keep `config.toml`, `secrets.toml`, `briefing.toml` and `newsy.sqlite3` between
versions. Database migrations run automatically on startup.

## Troubleshooting

**`newsy setup` says it needs an interactive terminal.** Use
`newsy setup --headless`, or give Docker a TTY with `docker compose run --rm
newsy setup`.

**`newsy run` exits with “no paired Telegram chat”.** Run `newsy pair` or the
setup wizard.

**Pairing times out.** Make sure you sent the code to the bot itself, in a
private chat, and that no other process is polling the same bot token.

**A key or token is rejected.** Run `newsy setup` again or `newsy config check`.
Keys are never shown, sent or changed through Telegram.

**Search is empty or rate limited.** Publisher feeds fail independently. GDELT
may rate-limit an IP; switch to `rss` or try later. `newsy config check` reports
the selected search provider separately.

**Model works but tool calling does not.** Choose a tool-calling model.
`newsy config check` warns when no tool call is observed.

**Permission denied writing `./data`.** Use the uid the container runs as:
`sudo chown -R 10001:10001 data`, or set `NEWSY_UID` and `NEWSY_GID` to your
own ids.

## Uninstall

Stop the service or container, then remove the binary/image and the data
directory. The data directory contains your reports, memory and credentials, so
delete it deliberately:

```bash
docker compose down
rm -rf data
```

For systemd:

```bash
sudo systemctl disable --now newsy
sudo rm /etc/systemd/system/newsy.service
sudo rm -rf /var/lib/newsy
```
