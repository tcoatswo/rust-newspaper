# `rust-newspaper/` — The Daily Rust Journal

A self-contained Rust **library + CLI**: an async map-reduce pipeline that fans
out to a search-grounded AI API *and* a live quote feed, collects one causal
trade *brief* per market desk, and renders the composed edition three ways —

- **`newspaper.html`** — a classic Wall Street broadsheet (masthead ticker
  tape, VIX-driven "Market Weather", highest-conviction front-page lead,
  correlated-risk box, print stylesheet);
- **`newspaper.md`** — a compact Markdown edition for Telegram / newsletters;
- **`edition.json`** — a structured document (`schema_version: 1`) so agents
  and downstream pipelines parse briefs instead of scraping HTML.

The crate has no dependencies on the rest of this repository — drop the
directory into any Cargo workspace. Agents: start with [`AGENTS.md`](AGENTS.md).

---

## Quick start (CLI)

```bash
cd rust-newspaper
cp config.example.toml config.toml   # git-ignored; fill in [api].key …
# …or skip the file entirely and just:
export PERPLEXITY_API_KEY="pplx-..."
cargo run --release
open newspaper.html
```

A search-grounded key (Perplexity `sonar*` by default) is required — it is what
makes the analyst prompt's *verifiable-only* policy enforceable. The tool
refuses to run without one rather than fabricate market data.

## Quick start (library)

```rust
use rust_newspaper::{compose, Config};

let mut config = Config::default();
config.api_key = std::env::var("PERPLEXITY_API_KEY")?;
config.validate()?;

let edition = compose(&config).await?;   // concurrent fan-out happens here
let html = edition.to_html();
let json = edition.to_json();            // machine-readable briefs
for (desk, brief) in edition.published_briefs() {
    println!("{}: {} ({}%)", desk.section, brief.headline, brief.confidence);
}
```

`Config::load(path)` gives library users the same layered resolution the CLI
uses; `run(&config)` reproduces the CLI's compose-and-write-outputs behavior.

---

## How it works

```
        ┌────────── MAP (concurrent) ───────────┐
DESKS ─▶ │ tokio::spawn ─▶ POST /chat ─▶ Brief  │ ─┐
        │  (one task per configured desk)       │  │
        └───────────────────────────────────────┘  ├─▶ REDUCE
        ┌────────── MAP (concurrent) ───────────┐  │   join_all both fan-outs
TAPE  ─▶ │ tokio::spawn ─▶ GET /chart ─▶ Quote  │ ─┤   pick lead (max conf.)
        │  (^GSPC, ^VIX, CL=F, BTC-USD, …)      │  │   flag correlated tickers
        └───────────────────────────────────────┘  │   render → HTML / MD / JSON
                                                   ┘             (+ dated archive)
```

- **Map** — each desk becomes an independent `tokio` task, so *N* desks cost
  roughly one round-trip of latency. Each task sends the causal-inference
  analyst prompt and expects a strict-JSON `Brief` back (≥ 2 causal hops,
  ≥ 2 sources, calibrated 1–99 confidence). A second fan-out fetches tape
  quotes from a Yahoo-chart-style endpoint. Transient failures (429/5xx/
  transport) retry with exponential backoff.
- **Reduce** — results fold into an `Edition`: highest-confidence brief is
  promoted to the front-page lead, duplicate tickers raise a correlated-risk
  note, the above-the-fold list reads in conviction order. **Failure
  tolerant:** a dead desk becomes an "Editor's Note"/"Desk Off the Wire" card
  (`status: "failed"` in JSON); an unreachable quote drops off the tape;
  nothing crashes the edition.

## Module map

| File | Contents |
|---|---|
| `src/lib.rs` | Public API: `compose`, `run`, re-exports |
| `src/config.rs` | Layered `Config` (defaults < `config.toml` < env), validation |
| `src/model.rs` | `Desk`, `Brief`, `Edition`, editorial logic (lead, correlated risk, weather) |
| `src/fetch.rs` | Analyst prompt, chat + quote HTTP calls, retry, JSON extraction |
| `src/render.rs` | HTML / Markdown / JSON renderers, typography, embedded CSS |
| `src/main.rs` | Thin CLI (`--config`, `--print-example-config`) |

## Configuration

Precedence: **built-in defaults < `config.toml` < environment variables**.
Every knob is documented inline in [`config.example.toml`](config.example.toml)
(regenerate any time with `rust-newspaper --print-example-config`), including:
API key/endpoint/model, retries and timeouts, all four outputs, tape symbols,
and the `[[desks]]` editorial line-up. Unknown keys in the file are rejected so
typos fail loudly. Secrets are cleaner in the environment; `config.toml` is
git-ignored either way.

## Testing without a key or network

```bash
python3 examples/mock_api.py &     # synthetic chat + quote endpoints on :8899
PERPLEXITY_API_KEY=test \
NEWS_API_BASE_URL=http://127.0.0.1:8899/chat \
NEWS_QUOTE_BASE_URL=http://127.0.0.1:8899/quotes \
NEWS_RETRIES=0 NEWS_OUTPUT_JSON=edition.json cargo run
```

The mock exercises every branch: published briefs, a fenced-JSON reply, a
no-trade desk, a 500-failure desk, and a 404 quote. `cargo test` needs no
network at all.

## Scheduling it daily

Cron the CLI with `archive_dir` set for dated back issues; pipe the Markdown
edition to any messenger (in this repo, `helpers/send_telegram.py` works out of
the box, but the crate itself has no such dependency).

---

## ⚠️ Disclaimer

This tool produces **informational and educational analysis only — not
investment advice.** Output quality depends entirely on the upstream model and
its sources; prices and events may be stale or wrong. Every generated edition
carries this disclaimer in its footer. Do your own research; trading involves
substantial risk of loss.

## License

MIT-0 (MIT No Attribution) — see the repository-root [LICENSE](../LICENSE).
Commercial use permitted; no credit required.
