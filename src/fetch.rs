//! The MAP phase: concurrent, retrying HTTP calls — one chat-completion call
//! per desk (the analyst brief) and one chart call per tape symbol (quotes).
//! Everything here returns rich errors upward; nothing panics the edition.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::model::{Brief, Desk, DeskOutcome, Source, TapeEntry, TapeSymbol};

// ---------------------------------------------------------------------------
// The analyst prompt (the contract with the model)
// ---------------------------------------------------------------------------

/// System prompt: the causal-inference market-analyst brief. It enforces the
/// verifiable-only data policy, the minimum causal-hop count, calibrated
/// confidence, and — critically — a **strict JSON** response so the reduce
/// phase can render deterministically.
pub const ANALYST_SYSTEM_PROMPT: &str = r#"You are a causal-inference market analyst writing today's trade-desk column.

GOAL
Identify a current, VERIFIED breaking-news event X (from roughly the last 48 hours)
with an anticipated near-term causal effect Y on markets, then propose one trade
do(Trade) to capitalize on the expected or partially realized impact.

HARD RULES
- Use live web search. Use ONLY real, currently verifiable news. NEVER invent,
  extrapolate, or fill gaps with fictional or template data. If nothing on your beat
  qualifies today, say so (see NO-TRADE below) rather than fabricating.
- Require at least 2 causal hops (X -> hop1 -> hop2 -> asset). First-order impact is
  assumed already priced in; reach for second- or higher-order effects.
- Confirm the event with >= 2 independent sources. Anchor every price to a quoted
  source with an "as of" timestamp.
- Calibrate confidence (integer 1..=99) to the verified/inferred mix: mostly-verified
  ~ 55-75; heavily inferred ~ 25-50. Never cluster at the top.
- This is informational analysis, not investment advice.

OUTPUT FORMAT
Respond with a SINGLE JSON object and NOTHING else (no markdown, no code fences).
Schema:
{
  "qualifies": true,
  "headline": "newspaper-style headline grounded in the verified event",
  "dateline": "e.g. NEW YORK, Jul 4 — 2:15 PM ET",
  "ticker": "PRIMARY_TICKER",
  "asset_name": "Company or asset name",
  "intervention": "Long | Short | Long Call | Long Put | ...",
  "window": "trade horizon, e.g. 3-5 sessions",
  "story": "90-130 words. Wire-service voice, present tense, short declaratives. Lede on the event, then walk the causal chain hop by hop. Label figures inline (e.g. 'Projected Change: +2.5%'). Mark '(inferred)' the instant the chain leaves sourced fact.",
  "entry": "entry reference + trigger, e.g. 'break below $842 (last $848, as of 2:15 PM ET)'",
  "targets": "1-2 labeled levels, e.g. 'T1 $815 / T2 $790'",
  "stop": "stop-loss, e.g. 'close > $860'",
  "invalidation": "thesis-invalidation condition, e.g. 'OPEC delays cut decision'",
  "time_stop": "time-based exit, e.g. 'EOD Day 3 if no momentum'",
  "confidence": 62,
  "thesis_tag": "<= 8 words summarizing the thesis",
  "sources": [{"title": "Source name / headline", "url": "https://..."}]
}

NO-TRADE
If nothing on your beat qualifies under these rules today, respond with:
{ "qualifies": false, "note": "one sentence on why nothing qualified", "sources": [] }
"#;

/// The per-desk user prompt. Kept tiny: the heavy lifting lives in the system
/// prompt; this just points the analyst at one beat.
fn user_prompt_for(desk: &Desk) -> String {
    format!(
        "Beat: {section}. Focus specifically on: {focus}. Find at most ONE qualifying \
         event on this beat and return the JSON object per the schema. Today is {date}.",
        section = desk.section,
        focus = desk.focus,
        date = Local::now().format("%A, %B %-d, %Y"),
    )
}

// ---------------------------------------------------------------------------
// Wire types: chat-completion request/response (OpenAI/Perplexity compatible)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage<'a>>,
    temperature: f32,
    max_tokens: u32,
}

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<ChatChoice>,
    /// Perplexity returns top-level citations alongside the message; harmless
    /// (and useful) to capture when present.
    #[serde(default)]
    citations: Vec<String>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Deserialize)]
struct ChatChoiceMessage {
    content: String,
}

// ---------------------------------------------------------------------------
// Desk fetch
// ---------------------------------------------------------------------------

/// Fetch and parse a single desk's brief. Returns a `DeskOutcome` — never
/// panics — so the caller can fold failures into the paper as notes.
pub async fn fetch_brief(client: reqwest::Client, config: Arc<Config>, desk: Desk) -> DeskOutcome {
    match fetch_brief_inner(&client, &config, &desk).await {
        Ok(brief) if brief.qualifies => DeskOutcome::Published(Box::new(brief)),
        Ok(brief) => {
            let note = if brief.note.is_empty() {
                "No qualifying event on this beat today.".to_string()
            } else {
                brief.note
            };
            DeskOutcome::NoTrade(note)
        }
        Err(e) => DeskOutcome::Failed(format!("{e:#}")),
    }
}

/// The fallible core of the map task, split out so `fetch_brief` can turn any
/// error into a rendered note.
async fn fetch_brief_inner(
    client: &reqwest::Client,
    config: &Config,
    desk: &Desk,
) -> Result<Brief> {
    let user_prompt = user_prompt_for(desk);
    let request = ChatRequest {
        model: &config.model,
        messages: vec![
            ChatMessage {
                role: "system",
                content: ANALYST_SYSTEM_PROMPT,
            },
            ChatMessage {
                role: "user",
                content: &user_prompt,
            },
        ],
        temperature: config.temperature,
        max_tokens: config.max_tokens,
    };

    // Retry transient failures (transport errors, 429, 5xx) with exponential
    // backoff: 1s, 2s, 4s… Hard client errors (4xx) fail fast — retrying a bad
    // request or key wastes the edition's deadline.
    let mut attempt: u32 = 0;
    let response = loop {
        let sent = client
            .post(&config.base_url)
            .bearer_auth(&config.api_key)
            .json(&request)
            .send()
            .await;
        match sent {
            Ok(resp) => {
                let status = resp.status();
                let transient = status.as_u16() == 429 || status.is_server_error();
                if transient && attempt < config.retries {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
                    continue;
                }
                break resp;
            }
            Err(_) if attempt < config.retries => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
            }
            Err(e) => return Err(e).context("HTTP request failed after retries"),
        }
    };

    let status = response.status();
    let text = response
        .text()
        .await
        .context("failed to read response body")?;
    if !status.is_success() {
        return Err(anyhow!("API returned {status}: {}", truncate(&text, 300)));
    }

    let parsed: ChatResponse =
        serde_json::from_str(&text).context("response was not valid chat-completion JSON")?;
    let content = parsed
        .choices
        .into_iter()
        .next()
        .map(|c| c.message.content)
        .ok_or_else(|| anyhow!("API response contained no choices"))?;

    let mut brief = parse_brief(&content).context("analyst reply was not the expected JSON")?;

    // If the model omitted structured sources but the transport surfaced
    // citations (Perplexity), backfill them so the column still links out.
    if brief.sources.is_empty() && !parsed.citations.is_empty() {
        brief.sources = parsed
            .citations
            .into_iter()
            .map(|url| Source {
                title: url.clone(),
                url,
            })
            .collect();
    }

    Ok(brief)
}

/// Extract the JSON object from the model's reply. Models occasionally wrap
/// JSON in prose or ```json fences despite instructions, so we locate the
/// outermost balanced object before deserializing.
fn parse_brief(content: &str) -> Result<Brief> {
    let json_slice = extract_json_object(content)
        .ok_or_else(|| anyhow!("no JSON object found in reply: {}", truncate(content, 200)))?;
    let brief: Brief = serde_json::from_str(json_slice)?;
    Ok(brief)
}

/// Return the substring spanning the first top-level `{ ... }` object, honoring
/// braces inside string literals and escapes.
fn extract_json_object(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let start = s.find('{')?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for i in start..bytes.len() {
        let c = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
            continue;
        }
        match c {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Quote fetch (masthead tape)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct YahooChart {
    chart: YahooChartInner,
}

#[derive(Deserialize)]
struct YahooChartInner {
    #[serde(default)]
    result: Option<Vec<YahooResult>>,
}

#[derive(Deserialize)]
struct YahooResult {
    meta: YahooMeta,
}

#[derive(Deserialize)]
struct YahooMeta {
    #[serde(rename = "regularMarketPrice")]
    price: Option<f64>,
    #[serde(rename = "chartPreviousClose")]
    chart_prev: Option<f64>,
    #[serde(rename = "previousClose")]
    prev: Option<f64>,
}

/// Fetch one quote from the chart endpoint. Failures are logged by the caller
/// and the symbol simply drops off the tape — market data is garnish, not a
/// hard dependency.
pub async fn fetch_quote(
    client: &reqwest::Client,
    base_url: &str,
    ts: &TapeSymbol,
) -> Result<TapeEntry> {
    let url = format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        urlencode(&ts.symbol)
    );
    let response = client
        .get(&url)
        .query(&[("interval", "1d"), ("range", "1d")])
        .send()
        .await
        .context("quote request failed")?;
    let status = response.status();
    let text = response.text().await.context("failed to read quote body")?;
    if !status.is_success() {
        return Err(anyhow!("quote API returned {status}"));
    }
    let parsed: YahooChart = serde_json::from_str(&text).context("quote JSON did not parse")?;
    let meta = parsed
        .chart
        .result
        .and_then(|mut v| {
            if v.is_empty() {
                None
            } else {
                Some(v.remove(0))
            }
        })
        .map(|r| r.meta)
        .ok_or_else(|| anyhow!("chart result was empty"))?;
    let last = meta
        .price
        .ok_or_else(|| anyhow!("no regularMarketPrice in chart meta"))?;
    let prev = meta.chart_prev.or(meta.prev).unwrap_or(0.0);
    let change_pct = if prev > 0.0 {
        (last - prev) / prev * 100.0
    } else {
        0.0
    };
    Ok(TapeEntry {
        symbol: ts.symbol.clone(),
        label: ts.label.clone(),
        last,
        change_pct,
    })
}

/// Percent-encode a symbol for a URL path segment (Yahoo symbols contain `^`,
/// `=`, and the like).
fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_plain_object() {
        let s = r#"{"a": 1}"#;
        assert_eq!(extract_json_object(s), Some(r#"{"a": 1}"#));
    }

    #[test]
    fn extract_fenced_object() {
        let s = "Here you go:\n```json\n{\"a\": {\"b\": 2}}\n```\nthanks";
        assert_eq!(extract_json_object(s), Some(r#"{"a": {"b": 2}}"#));
    }

    #[test]
    fn extract_honors_braces_inside_strings() {
        let s = r#"prose {"note": "a } inside a string", "n": 1} trailing"#;
        assert_eq!(
            extract_json_object(s),
            Some(r#"{"note": "a } inside a string", "n": 1}"#)
        );
    }

    #[test]
    fn extract_none_when_absent() {
        assert_eq!(extract_json_object("no json here"), None);
        assert_eq!(extract_json_object("{unclosed"), None);
    }

    #[test]
    fn urlencode_escapes_symbol_punctuation() {
        assert_eq!(urlencode("^GSPC"), "%5EGSPC");
        assert_eq!(urlencode("CL=F"), "CL%3DF");
        assert_eq!(urlencode("BTC-USD"), "BTC-USD");
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 3), "hél…");
        assert_eq!(truncate("ok", 10), "ok");
    }

    #[test]
    fn parse_brief_handles_no_trade_reply() {
        let b = parse_brief(r#"{"qualifies": false, "note": "quiet day"}"#).unwrap();
        assert!(!b.qualifies);
        assert_eq!(b.note, "quiet day");
    }
}
