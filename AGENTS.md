# AGENTS.md — rust-newspaper

Operating manual for coding agents (and humans in a hurry) working with this
crate. It is self-contained: nothing here depends on the rest of the parent
repository.

## What this is

A Rust library + CLI that concurrently queries a search-grounded chat API (one
task per market "desk") and a quote API, then renders a trade-brief newspaper.
Library entry points: `rust_newspaper::{compose, run, Config}` (see `src/lib.rs`
rustdoc). CLI: `rust-newspaper [--config path]`.

## Commands

```bash
cargo build                                # compile
cargo test                                 # unit + doc tests (no network needed)
cargo clippy --all-targets -- -D warnings  # lint (CI enforces this)
cargo fmt --check                          # formatting (CI enforces this)
cargo run -- --help                        # CLI usage
cargo run -- --print-example-config        # emit the annotated config template
```

## Configuration (layered: defaults < config.toml < env vars)

- Template: `config.example.toml` — copy to `config.toml` (git-ignored).
- Required: an API key — `PERPLEXITY_API_KEY` / `NEWS_API_KEY` /
  `OPENAI_API_KEY` env var, or `[api].key` in the file.
- Config file resolution: `--config <path>` > `$NEWS_CONFIG` > `./config.toml`.
- Every file setting has an env override (named in the template's comments).
- Unknown keys in `config.toml` are **rejected** (typos fail loudly).
- The tool refuses to run without an API key rather than fabricate market data.
  Do not "fix" that by inventing content.

## Outputs

| Artifact | Config | Contents |
|---|---|---|
| `newspaper.html` | `[output].html` / `NEWS_OUTPUT` | Self-contained broadsheet (no external assets) |
| `newspaper.md` | `[output].markdown` / `NEWS_OUTPUT_MD` | Compact Markdown edition |
| `edition.json` | `[output].json` / `NEWS_OUTPUT_JSON` | **Machine-readable edition — parse this, not the HTML** |
| `editions/rust-journal-YYYY-MM-DD.html` | `[output].archive_dir` / `NEWS_ARCHIVE_DIR` | Dated back issues |

JSON document shape (`schema_version: 1`):

```json
{
  "schema_version": 1,
  "generated_at": "RFC3339",
  "date_line": "…", "edition_time": "…", "masthead": "…",
  "weather": "… or null",
  "correlated_risk": "… or null",
  "lead_section": "SECTION NAME or null",
  "counts": {"published": 3, "no_trade": 1, "failed": 1},
  "tape": [{"symbol": "^GSPC", "label": "S&P 500", "last": 6234.56, "change_pct": 0.45}],
  "desks": [
    {"section": "…", "focus": "…", "status": "published", "brief": {"ticker": "…", "headline": "…", "confidence": 62, "entry": "…", "targets": "…", "stop": "…", "invalidation": "…", "time_stop": "…", "window": "…", "story": "…", "thesis_tag": "…", "sources": [{"title": "…", "url": "…"}]}},
    {"section": "…", "focus": "…", "status": "no_trade", "note": "…"},
    {"section": "…", "focus": "…", "status": "failed", "error": "…"}
  ]
}
```

## Exit codes

- `0` — edition produced. Individual desk failures do **not** fail the run;
  they appear as `status: "failed"` desks in the JSON and note cards in the
  HTML. Check `counts` if you need to alert on degraded editions.
- `1` — configuration or output I/O error (message on stderr).
- `2` — CLI usage error.

Human-readable progress goes to **stderr**; stdout is reserved (only
`--print-example-config`, `--help`, `--version` write to it).

## Offline development (no key, no network)

`examples/mock_api.py` serves both the chat endpoint and the quote endpoint
with synthetic data covering every code path (published briefs, a fenced-JSON
reply, a no-trade desk, a 500-failure desk, a 404 quote):

```bash
python3 examples/mock_api.py &            # listens on 127.0.0.1:8899
PERPLEXITY_API_KEY=test \
NEWS_API_BASE_URL=http://127.0.0.1:8899/chat \
NEWS_QUOTE_BASE_URL=http://127.0.0.1:8899/quotes \
NEWS_RETRIES=0 \
NEWS_OUTPUT_JSON=edition.json \
cargo run
```

Expected: exit 0; 3/5 desks published; 7 quotes on the tape; `edition.json`
has `counts == {published:3, no_trade:1, failed:1}`.

## Invariants to preserve when editing

1. **No fabricated data.** The analyst prompt's verifiable-only policy and the
   no-key refusal are product decisions, not bugs.
2. **Failure tolerance.** One desk/quote failing must never crash the edition.
3. **Strict JSON contract.** `Brief` (src/model.rs) mirrors the schema embedded
   in `ANALYST_SYSTEM_PROMPT` (src/fetch.rs) — change them together.
4. **Escape model output.** Every model-provided string rendered into HTML goes
   through `render::esc`.
5. **`schema_version`.** Bump it (and this file) on breaking JSON shape changes.
6. **Secrets stay out of git.** `config.toml` is git-ignored; keep it that way.
   Never commit a real key, including in tests or examples.
