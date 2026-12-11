# AGENTS.md

Newsy is a single Rust binary: Telegram bot + daily scheduler + agentic news
research. Read `README.md` for user-facing behaviour before changing internals.

## Build and check

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo run -- run-once --dry-run   # real network, needs keys
```

CI runs fmt, clippy and tests with no secrets. Keep tests offline: mock
`LlmProvider`, `SearchProvider` and `DeliveryChannel` (see `tests/offline.rs`)
or use the fixtures in `tests/fixtures/`.

## Layout

- `src/agent.rs` — tool loop, budgets, evidence index, report/follow-up runs.
  The first valid `send_report` is held for a fact-check round; the second
  submission is accepted. Keep the mock tests' extra turn in sync.
- `src/llm/` — `LlmProvider` trait and three wire adapters. Provider-specific
  replay fields (`reasoning_content`) live in `LlmTurn.replay`.
- `src/search/` — RSS/Atom feeds, GDELT, composite. RSS snapshot is cached per
  provider instance (one run).
- `src/fetch.rs` — SSRF guard, redirect handling, throttling, extraction with
  `readabilityrs`. Public HTTP(S) only.
- `src/report.rs` — briefing parsing, reader-profile prompts, validation,
  footer, Telegram splitting and markdown-to-HTML.
- `src/store.rs` + `migrations/` — SQLite WAL. Add schema changes as a new
  migration; never edit an applied one.
- `src/setup.rs` — blocking ratatui wizard plus `setup --headless` line prompts.
  Network checks run on background threads in the TUI so it stays responsive.
- `src/pair.rs` — shared Telegram pairing (`newsy pair`, headless setup, TUI).
  Telegram allows one long-poll consumer per token.
- `src/service.rs` — watch channel of `Settings`, bounded job queue, worker.
- `src/bot.rs` — authorisation first, then commands/callbacks.
- `src/scheduler.rs` — `next_slot` DST rules; durable per-local-date claims.

## Gotchas

- Telegram counts UTF-16 code units. Use `report::split_message`; chunks are
  converted to HTML afterwards, so keep the safety margin.
- `deliveries.message_id` is how story replies are routed. Do not bypass
  `TelegramChannel::deliver` for reports.
- DeepSeek defaults to thinking mode and requires `reasoning_content` replay
  with tool calls. The OpenAI adapter preserves the raw assistant message.
  `thinking = "disabled"` is only sent to deepseek.com endpoints.
- Scheduler slots are computed in the configured IANA timezone. Tabular gaps
  roll forward to the first valid minute; folds use the earlier occurrence.
- Config writes are atomic; secrets are `0600` on unix. Never print keys.
- Bot changes persist `config.toml` only. Secret changes belong in `newsy setup`
  or the environment.
- Onboarding preferences live in `Config` (`interests`, `avoid`,
  `report.length`, `report.tone`, `region`, `language`) and are rendered by
  `report::reader_profile`. Keep both TUI steps and headless prompts in sync
  when adding a new preference.
- `run-once --dry-run` must not create report/story rows. Run records are only
  written by real runs.
- Telegram permits one long-poll consumer per bot token. Do not start `run`
  during `setup`.

## Style

Small modules, typed errors at boundaries (`LlmError`, `SearchError`,
`DeliveryError`, `FetchError`), `anyhow` in orchestration. No comments that
restate code. Keep prompts in `briefing.example.toml`, not hard-coded prose.
