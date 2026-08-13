//! # rust-newspaper — The Daily Rust Journal
//!
//! An async **map-reduce** pipeline that fans out to a search-grounded AI API
//! (one `tokio` task per market desk) and a live quote feed, then reduces the
//! results into a single [`Edition`] renderable as broadsheet HTML, compact
//! Markdown, or a structured JSON document for machines.
//!
//! ## Embedding (library use)
//!
//! ```no_run
//! use rust_newspaper::{compose, Config};
//!
//! # async fn demo() -> anyhow::Result<()> {
//! let mut config = Config::default();
//! config.api_key = std::env::var("PERPLEXITY_API_KEY")?;
//! config.validate()?;
//!
//! let edition = compose(&config).await?;     // network fan-out happens here
//! let html = edition.to_html();              // broadsheet
//! let json = edition.to_json();              // machine-readable briefs
//! for (desk, brief) in edition.published_briefs() {
//!     println!("{}: {} ({}%)", desk.section, brief.headline, brief.confidence);
//! }
//! # Ok(()) }
//! ```
//!
//! Or call [`run`] to get the CLI behavior (compose + write every output the
//! config enables). Configuration layers as **defaults < `config.toml` < env
//! vars** via [`Config::load`]; see `config.example.toml` for every knob.
//!
//! ## Failure model
//!
//! The reduce phase is *failure-tolerant*: a desk whose API call errors out,
//! times out, or returns unparseable JSON becomes an "Editor's Note" / "Desk
//! Off the Wire" card (status `failed` in the JSON edition), and a quote that
//! can't be fetched simply drops off the tape. Transient failures (HTTP 429 /
//! 5xx / transport) retry with exponential backoff first. [`compose`] only
//! errors on non-recoverable setup problems (e.g. the HTTP client); [`run`]
//! additionally errors when an output file cannot be written.

pub mod config;
pub mod fetch;
pub mod model;
pub mod render;

use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::{Datelike, Local};
use futures::future::join_all;

pub use config::Config;
pub use model::{Brief, Desk, DeskOutcome, DeskReport, Edition, Source, TapeEntry, TapeSymbol};

/// What [`run`] did: counts for logging/alerting plus every file it wrote.
pub struct RunSummary {
    pub desks_total: usize,
    pub desks_published: usize,
    pub tape_quotes: usize,
    pub outputs_written: Vec<String>,
}

/// MAP + REDUCE: fan out to every desk and tape symbol concurrently, fold the
/// results into an [`Edition`]. Performs no file I/O — renderers are on the
/// returned edition (`to_html` / `to_markdown` / `to_json`).
pub async fn compose(config: &Config) -> Result<Edition> {
    let config = Arc::new(config.clone());

    let client = reqwest::Client::builder()
        .timeout(config.timeout)
        .user_agent(concat!("rust-newspaper/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("failed to build HTTP client")?;

    // ---- MAP -------------------------------------------------------------
    // Two concurrent fan-outs sharing one runtime: the AI desks and the quote
    // tape. `tokio::spawn` puts each call on the scheduler; we hold the
    // JoinHandles and await both groups together below.
    let desk_tasks: Vec<_> = config
        .desks
        .iter()
        .map(|desk| {
            // Clone per task: the spawned future must own everything ('static).
            let desk = desk.clone();
            let client = client.clone(); // cheap: reqwest::Client is Arc inside
            let config = Arc::clone(&config);
            tokio::spawn(async move { fetch::fetch_brief(client, config, desk).await })
        })
        .collect();

    let tape_tasks: Vec<_> = config
        .tape
        .iter()
        .map(|ts| {
            let ts = ts.clone();
            let client = client.clone();
            let base = config.quote_base_url.clone();
            tokio::spawn(async move {
                let result = fetch::fetch_quote(&client, &base, &ts).await;
                (ts, result)
            })
        })
        .collect();

    let (desk_joined, tape_joined) = tokio::join!(join_all(desk_tasks), join_all(tape_tasks));

    // ---- REDUCE ----------------------------------------------------------
    // Fold every task result into ordered desk outcomes. A panicked task
    // (JoinError) is downgraded to a Failed card rather than aborting the run.
    let mut desks = Vec::with_capacity(desk_joined.len());
    for (desk, res) in config.desks.iter().zip(desk_joined) {
        let outcome = match res {
            Ok(outcome) => outcome,
            Err(join_err) => DeskOutcome::Failed(format!("task panicked: {join_err}")),
        };
        desks.push(DeskReport {
            desk: desk.clone(),
            outcome,
        });
    }

    // Quotes are best-effort: log what dropped, print what resolved.
    let mut tape = Vec::new();
    for res in tape_joined {
        match res {
            Ok((_ts, Ok(entry))) => tape.push(entry),
            Ok((ts, Err(e))) => eprintln!("tape: {} unavailable: {e:#}", ts.symbol),
            Err(join_err) => eprintln!("tape: task panicked: {join_err}"),
        }
    }
    let weather = tape
        .iter()
        .find(|t| t.symbol == "^VIX")
        .map(|t| format!("{} (VIX {:.2})", model::market_weather(t.last), t.last));

    let now = Local::now();
    Ok(Edition {
        generated_at: now.to_rfc3339(),
        date_line: now.format("%A, %B %-d, %Y").to_string(),
        edition_time: now.format("%-I:%M %p %Z").to_string(),
        masthead_meta: format!(
            "Vol. {} — No. {}",
            render::roman(now.year() - 2025),
            now.ordinal()
        ),
        desks,
        tape,
        weather,
    })
}

/// Compose an edition and write every output the config enables (HTML,
/// Markdown, JSON, dated archive). This is the CLI's whole behavior; call
/// [`compose`] directly if you want the [`Edition`] without file I/O.
pub async fn run(config: &Config) -> Result<RunSummary> {
    let edition = compose(config).await?;
    let mut outputs = Vec::new();

    if let Some(path) = &config.html_output {
        tokio::fs::write(path, edition.to_html())
            .await
            .with_context(|| format!("failed to write {path}"))?;
        outputs.push(path.clone());
    }

    if let Some(dir) = &config.archive_dir {
        tokio::fs::create_dir_all(dir)
            .await
            .with_context(|| format!("failed to create archive dir {dir}"))?;
        let dated = format!(
            "{}/rust-journal-{}.html",
            dir.trim_end_matches('/'),
            Local::now().format("%Y-%m-%d")
        );
        tokio::fs::write(&dated, edition.to_html())
            .await
            .with_context(|| format!("failed to write {dated}"))?;
        outputs.push(dated);
    }

    if let Some(path) = &config.md_output {
        tokio::fs::write(path, edition.to_markdown())
            .await
            .with_context(|| format!("failed to write {path}"))?;
        outputs.push(path.clone());
    }

    if let Some(path) = &config.json_output {
        tokio::fs::write(path, edition.to_json())
            .await
            .with_context(|| format!("failed to write {path}"))?;
        outputs.push(path.clone());
    }

    Ok(RunSummary {
        desks_total: edition.desks.len(),
        desks_published: edition.published_briefs().count(),
        tape_quotes: edition.tape.len(),
        outputs_written: outputs,
    })
}
