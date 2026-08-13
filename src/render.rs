//! The renderers: one composed [`Edition`] in, three artifacts out — the
//! broadsheet HTML, a compact Markdown edition (Telegram/newsletter-ready),
//! and a structured JSON document (`schema_version` 1) for machines/agents.

use serde::Serialize;

use crate::model::{Brief, DeskOutcome, DeskReport, Edition, TapeEntry};

// ---------------------------------------------------------------------------
// JSON edition (the agent interface)
// ---------------------------------------------------------------------------

/// Version of the JSON document layout. Bump on breaking shape changes.
pub const JSON_SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
struct EditionDoc<'a> {
    schema_version: u32,
    generated_at: &'a str,
    date_line: &'a str,
    edition_time: &'a str,
    masthead: &'a str,
    weather: Option<&'a str>,
    correlated_risk: Option<String>,
    /// Section name of the front-page lead (highest-confidence brief), if any.
    lead_section: Option<&'a str>,
    counts: Counts,
    tape: &'a [TapeEntry],
    desks: Vec<DeskDoc<'a>>,
}

#[derive(Serialize)]
struct Counts {
    published: usize,
    no_trade: usize,
    failed: usize,
}

#[derive(Serialize)]
struct DeskDoc<'a> {
    section: &'a str,
    focus: &'a str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    brief: Option<&'a Brief>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

impl Edition {
    /// Serialize the edition as a structured JSON document — the stable,
    /// machine-readable interface for agents and downstream pipelines.
    pub fn to_json(&self) -> String {
        let lead_section = self
            .lead_index()
            .map(|i| self.desks[i].desk.section.as_str());
        let mut counts = Counts {
            published: 0,
            no_trade: 0,
            failed: 0,
        };
        let desks: Vec<DeskDoc> = self
            .desks
            .iter()
            .map(|d| {
                let (status, brief, note, error) = match &d.outcome {
                    DeskOutcome::Published(b) => {
                        counts.published += 1;
                        ("published", Some(b.as_ref()), None, None)
                    }
                    DeskOutcome::NoTrade(n) => {
                        counts.no_trade += 1;
                        ("no_trade", None, Some(n.as_str()), None)
                    }
                    DeskOutcome::Failed(e) => {
                        counts.failed += 1;
                        ("failed", None, None, Some(e.as_str()))
                    }
                };
                DeskDoc {
                    section: &d.desk.section,
                    focus: &d.desk.focus,
                    status,
                    brief,
                    note,
                    error,
                }
            })
            .collect();

        let doc = EditionDoc {
            schema_version: JSON_SCHEMA_VERSION,
            generated_at: &self.generated_at,
            date_line: &self.date_line,
            edition_time: &self.edition_time,
            masthead: &self.masthead_meta,
            weather: self.weather.as_deref(),
            correlated_risk: self.correlated_note(),
            lead_section,
            counts,
            tape: &self.tape,
            desks,
        };
        // A struct of strings and numbers cannot fail to serialize.
        serde_json::to_string_pretty(&doc).expect("edition JSON serialization")
    }

    /// Render the whole edition to a self-contained HTML string.
    pub fn to_html(&self) -> String {
        // The front-page lead runs full-width above the column grid; everyone
        // else flows into the columns in desk order.
        let lead_idx = self.lead_index();
        let mut lead = String::new();
        let mut columns = String::new();
        for (i, report) in self.desks.iter().enumerate() {
            let html = render_desk(report, Some(i) == lead_idx);
            if Some(i) == lead_idx {
                lead = html;
            } else {
                columns.push_str(&html);
            }
        }

        // Masthead ticker tape + market weather, only when quotes resolved.
        let tape_block = if self.tape.is_empty() {
            String::new()
        } else {
            let items: String = self
                .tape
                .iter()
                .map(|t| {
                    let (class, arrow) = if t.change_pct >= 0.0 {
                        ("up", "▲")
                    } else {
                        ("down", "▼")
                    };
                    format!(
                        "<span class=\"tape-item\"><b>{label}</b> {price} \
                         <span class=\"{class}\">{arrow} {chg:+.2}%</span></span>",
                        label = esc(&t.label),
                        price = fmt_price(t.last),
                        class = class,
                        arrow = arrow,
                        chg = t.change_pct,
                    )
                })
                .collect();
            let weather = self
                .weather
                .as_deref()
                .map(|w| format!("Market Weather: {} · ", esc(w)))
                .unwrap_or_default();
            format!(
                "<div class=\"tape\">{items}</div>\n\
                 <div class=\"weather-line\">{weather}Tape as of {time} · quotes via Yahoo Finance</div>",
                items = items,
                weather = weather,
                time = esc(&self.edition_time),
            )
        };

        // Above-the-fold TL;DR: one scannable line per published brief, in
        // conviction order so the lead reads first.
        let mut tldr = String::new();
        let mut any_published = false;
        for b in self.briefs_by_conviction() {
            any_published = true;
            tldr.push_str(&format!(
                "<li><span class=\"tt\">{ticker}</span> — {intervention} @ {entry} \
                 → {targets} <span class=\"tag\">{tag}</span> \
                 <span class=\"conf\">Confidence: {conf}%</span></li>\n",
                ticker = esc(&b.ticker),
                intervention = esc(&b.intervention),
                entry = esc(&b.entry),
                targets = esc(&b.targets),
                tag = esc(&b.thesis_tag),
                conf = b.confidence.min(99),
            ));
        }
        if !any_published {
            tldr.push_str(
                "<li><em>No qualifying trades this edition. See Editor's Notes below.</em></li>\n",
            );
        }
        let corr = self
            .correlated_note()
            .map(|n| format!("<p class=\"corr\">⚠ {}</p>", esc(&n)))
            .unwrap_or_default();

        format!(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>The Daily Rust Journal</title>
<style>{css}</style>
</head>
<body>
<div class="paper">
  <header class="masthead">
    <div class="rule-line">{masthead_meta} · A Causal-Inference Trade-Desk Broadsheet · Price: One Basis Point</div>
    <h1 class="nameplate">The Daily Rust Journal</h1>
    <div class="dateline-bar">
      <span>{date_line}</span>
      <span class="motto">"Second-Order or It's Already Priced In"</span>
      <span>Edition compiled {edition_time}</span>
    </div>
    {tape_block}
  </header>

  <section class="abovefold">
    <h2 class="section-kicker">Above the Fold</h2>
    <ul class="tldr">
      {tldr}
    </ul>
    {corr}
  </section>

  <hr class="thick">

  <main>
    {lead}
    <div class="columns">
    {columns}
    </div>
  </main>

  <footer class="colophon">
    <p><strong>Disclaimer:</strong> Informational and educational analysis only — not investment advice.
    Prices and events are as reported by the cited sources at the stated times and may be stale or incorrect.
    Do your own research. Trading involves substantial risk of loss.</p>
    <p class="imprint">Set in Rust · Composed by an async map-reduce over {n} desks · {edition_time}</p>
  </footer>
</div>
</body>
</html>
"#,
            css = BROADSHEET_CSS,
            masthead_meta = esc(&self.masthead_meta),
            date_line = esc(&self.date_line),
            edition_time = esc(&self.edition_time),
            tape_block = tape_block,
            tldr = tldr,
            corr = corr,
            lead = lead,
            columns = columns,
            n = self.desks.len(),
        )
    }

    /// Render a compact Markdown edition of the same paper — drops straight
    /// into Telegram or a newsletter pipeline.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# The Daily Rust Journal\n\n");
        out.push_str(&format!(
            "*{} — {} · Edition compiled {}*\n\n",
            self.masthead_meta, self.date_line, self.edition_time
        ));

        if !self.tape.is_empty() {
            let items: Vec<String> = self
                .tape
                .iter()
                .map(|t| {
                    let arrow = if t.change_pct >= 0.0 { "▲" } else { "▼" };
                    format!(
                        "**{}** {} ({} {:+.2}%)",
                        t.label,
                        fmt_price(t.last),
                        arrow,
                        t.change_pct
                    )
                })
                .collect();
            out.push_str(&format!("**Tape:** {}\n\n", items.join(" · ")));
            if let Some(w) = &self.weather {
                out.push_str(&format!("*Market Weather: {w}*\n\n"));
            }
        }

        out.push_str("---\n\n## Above the Fold\n\n");
        let mut any_published = false;
        for b in self.briefs_by_conviction() {
            any_published = true;
            out.push_str(&format!(
                "> **{}** — {} @ {} → {} | *{}* — Confidence: {}%\n",
                b.ticker,
                b.intervention,
                b.entry,
                b.targets,
                b.thesis_tag,
                b.confidence.min(99)
            ));
        }
        if !any_published {
            out.push_str("> *No qualifying trades this edition. See Editor's Notes below.*\n");
        }
        out.push('\n');
        if let Some(n) = self.correlated_note() {
            out.push_str(&format!("⚠ *{n}*\n\n"));
        }

        for report in &self.desks {
            out.push_str("---\n\n");
            match &report.outcome {
                DeskOutcome::Published(b) => {
                    out.push_str(&format!(
                        "## {}\n\n### {}\n\n*{}*\n\n{}\n\n",
                        report.desk.section, b.headline, b.dateline, b.story
                    ));
                    out.push_str(&format!(
                        "> **{}** · {} · {} · **Entry:** {} · **Targets:** {} · \
                         **Stop:** {} · **Invalidation:** {} · **Time stop:** {} · \
                         **Window:** {} · **Confidence:** {}% `{}`\n\n",
                        b.ticker,
                        b.asset_name,
                        b.intervention,
                        b.entry,
                        b.targets,
                        b.stop,
                        b.invalidation,
                        b.time_stop,
                        b.window,
                        b.confidence.min(99),
                        confidence_meter(b.confidence),
                    ));
                    if !b.sources.is_empty() {
                        out.push_str("**Sources:** ");
                        let links: Vec<String> = b
                            .sources
                            .iter()
                            .filter(|s| !s.url.is_empty())
                            .map(|s| {
                                let label = if s.title.trim().is_empty() {
                                    &s.url
                                } else {
                                    &s.title
                                };
                                format!("[{}]({})", label, s.url)
                            })
                            .collect();
                        out.push_str(&links.join(" · "));
                        out.push_str("\n\n");
                    }
                }
                DeskOutcome::NoTrade(note) => {
                    out.push_str(&format!(
                        "## {}\n\n**Editor's Note** — *{}*\n\n",
                        report.desk.section, note
                    ));
                }
                DeskOutcome::Failed(err) => {
                    out.push_str(&format!(
                        "## {}\n\n**Desk Off the Wire** — *this desk could not file in time: {}*\n\n",
                        report.desk.section, err
                    ));
                }
            }
        }

        out.push_str(
            "---\n\n*Disclaimer: informational and educational analysis only — not \
             investment advice. Do your own research; trading involves substantial \
             risk of loss.*\n",
        );
        out
    }
}

/// Render a single desk: a full column, a "no trade" note, or a failure card.
/// The lead runs full-width with a display headline; everyone else is a column.
fn render_desk(report: &DeskReport, is_lead: bool) -> String {
    let section = esc(&report.desk.section);
    match &report.outcome {
        DeskOutcome::Published(b) => {
            let mut sources = String::new();
            for s in &b.sources {
                if s.url.is_empty() {
                    continue;
                }
                let label = if s.title.trim().is_empty() {
                    &s.url
                } else {
                    &s.title
                };
                sources.push_str(&format!(
                    "<li><a href=\"{url}\">{label}</a></li>",
                    url = esc(&s.url),
                    label = esc(label),
                ));
            }
            if sources.is_empty() {
                sources.push_str("<li><em>Sources not provided.</em></li>");
            }
            let lead_class = if is_lead { " lead" } else { "" };
            let lead_tag = if is_lead {
                "<span class=\"lead-tag\">The Lead · Highest Conviction</span>"
            } else {
                ""
            };

            format!(
                r#"<article class="brief{lead_class}">
  <div class="section-kicker">{section} {lead_tag}</div>
  <h3 class="headline">{headline}</h3>
  <div class="byline">{dateline}</div>
  <p class="story">{story}</p>
  <blockquote class="ticket">
    <span class="tt">{ticker}</span> · {asset_name} · {intervention} ·
    <b>Entry:</b> {entry} · <b>Targets:</b> {targets} · <b>Stop:</b> {stop} ·
    <b>Invalidation:</b> {invalidation} · <b>Time stop:</b> {time_stop} ·
    <b>Window:</b> {window} · <b>Confidence:</b> {conf}% <span class="meter">{meter}</span>
  </blockquote>
  <div class="sources">
    <span class="sources-label">Sources</span>
    <ul>{sources}</ul>
  </div>
</article>"#,
                lead_class = lead_class,
                lead_tag = lead_tag,
                section = section,
                headline = esc(&b.headline),
                dateline = esc(&b.dateline),
                story = esc(&b.story),
                ticker = esc(&b.ticker),
                asset_name = esc(&b.asset_name),
                intervention = esc(&b.intervention),
                entry = esc(&b.entry),
                targets = esc(&b.targets),
                stop = esc(&b.stop),
                invalidation = esc(&b.invalidation),
                time_stop = esc(&b.time_stop),
                window = esc(&b.window),
                conf = b.confidence.min(99),
                meter = confidence_meter(b.confidence),
                sources = sources,
            )
        }
        DeskOutcome::NoTrade(note) => format!(
            r#"<article class="brief note">
  <div class="section-kicker">{section}</div>
  <h3 class="headline editors">Editor's Note</h3>
  <p class="story"><em>{note}</em></p>
</article>"#,
            section = section,
            note = esc(note),
        ),
        DeskOutcome::Failed(err) => format!(
            r#"<article class="brief note fail">
  <div class="section-kicker">{section}</div>
  <h3 class="headline editors">Desk Off the Wire</h3>
  <p class="story"><em>This desk could not file in time: {err}</em></p>
</article>"#,
            section = section,
            err = esc(err),
        ),
    }
}

// ---------------------------------------------------------------------------
// Typography helpers
// ---------------------------------------------------------------------------

/// Minimal HTML-escaping. Model output is untrusted text; escaping keeps a
/// stray `<` or `&` from breaking the broadsheet layout.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// A ten-block typographic confidence meter: 62% → "▮▮▮▮▮▮▯▯▯▯".
pub fn confidence_meter(conf: u8) -> String {
    let filled = ((usize::from(conf.min(99)) + 5) / 10).min(10);
    format!("{}{}", "▮".repeat(filled), "▯".repeat(10 - filled))
}

/// Format a price with thousands separators and two decimals: 6234.5 →
/// "6,234.50". Keeps the tape readable across indices, crude, and BTC.
pub fn fmt_price(v: f64) -> String {
    let neg = v < 0.0;
    let s = format!("{:.2}", v.abs());
    let (int_part, frac) = s.split_once('.').unwrap_or((s.as_str(), "00"));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (i, c) in int_part.chars().enumerate() {
        if i > 0 && (int_part.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}{}.{}", if neg { "-" } else { "" }, grouped, frac)
}

/// Roman numerals for the masthead volume ("Vol. I" = 2026).
pub fn roman(mut n: i32) -> String {
    if n <= 0 {
        return n.to_string();
    }
    const TABLE: &[(i32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for &(v, s) in TABLE {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Embedded stylesheet — classic broadsheet aesthetic
// ---------------------------------------------------------------------------

const BROADSHEET_CSS: &str = r#"
:root {
  --ink: #14110c;
  --paper: #f4f1e8;
  --rule: #14110c;
  --muted: #5c554a;
  --accent: #8b1a12; /* muted broadsheet red, reserved for tickers & declines */
  --quiet-blue: #2a3b6b; /* muted blue, reserved for links & advances */
}
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; }
body {
  background: #d9d4c7;
  color: var(--ink);
  font-family: Georgia, 'Times New Roman', 'Merriweather', serif;
  line-height: 1.5;
  padding: 24px 12px;
}
.paper {
  max-width: 1100px;
  margin: 0 auto;
  background: var(--paper);
  padding: 32px 40px 48px;
  border: 1px solid #c9c2b0;
  box-shadow: 0 10px 40px rgba(0,0,0,0.25);
}

/* Masthead */
.masthead { text-align: center; border-bottom: 3px double var(--rule); padding-bottom: 0; }
.rule-line {
  font-variant: small-caps;
  letter-spacing: 0.06em;
  font-size: 12px;
  color: var(--muted);
  border-top: 1px solid var(--rule);
  border-bottom: 1px solid var(--rule);
  padding: 4px 0;
  margin-bottom: 10px;
}
.nameplate {
  font-family: 'Old English Text MT', 'UnifrakturCook', Georgia, serif;
  font-size: clamp(40px, 8vw, 84px);
  font-weight: 900;
  letter-spacing: 0.01em;
  margin: 6px 0 8px;
  line-height: 1;
}
.dateline-bar {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  gap: 8px;
  font-size: 12px;
  font-variant: small-caps;
  letter-spacing: 0.05em;
  border-top: 1px solid var(--rule);
  padding-top: 6px;
  color: var(--muted);
}
.dateline-bar .motto { font-style: italic; }

/* Masthead ticker tape + market weather */
.tape {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 4px 18px;
  border-top: 1px solid var(--rule);
  margin-top: 6px;
  padding: 6px 0 4px;
  font-size: 13px;
}
.tape-item b { font-variant: small-caps; letter-spacing: 0.03em; }
.tape .up { color: var(--quiet-blue); }
.tape .down { color: var(--accent); }
.weather-line {
  font-size: 12px;
  font-style: italic;
  color: var(--muted);
  border-top: 1px dotted #b8b09c;
  padding: 3px 0 6px;
}

/* Above the fold */
.abovefold { margin: 18px 0 8px; }
.section-kicker {
  font-variant: small-caps;
  letter-spacing: 0.14em;
  font-weight: 700;
  font-size: 12px;
  color: var(--accent);
  border-bottom: 1px solid var(--rule);
  margin-bottom: 8px;
}
.tldr { list-style: none; margin: 0; padding: 0; }
.tldr li {
  padding: 5px 0;
  border-bottom: 1px dotted #b8b09c;
  font-size: 15px;
}
.tldr .tag { font-style: italic; color: var(--muted); }
.tldr .conf { float: right; font-variant: small-caps; font-size: 12px; color: var(--muted); }
.corr {
  margin: 10px 0 0;
  padding: 8px 12px;
  border: 1px solid var(--accent);
  color: var(--accent);
  font-size: 13px;
  font-style: italic;
}

hr.thick { border: none; border-top: 3px double var(--rule); margin: 16px 0 20px; }

/* Front-page lead: full width, display headline, story in two columns */
.brief.lead {
  border-width: 2px;
  margin-bottom: 24px;
}
.brief.lead .headline { font-size: 34px; line-height: 1.08; }
.brief.lead .story { column-count: 2; column-gap: 28px; }
.lead-tag {
  float: right;
  color: var(--muted);
  font-weight: 400;
  letter-spacing: 0.08em;
}
@media (max-width: 720px) { .brief.lead .story { column-count: 1; } }

/* Column grid */
.columns {
  column-count: 2;
  column-gap: 32px;
  column-rule: 1px solid #c3bba7;
}
@media (max-width: 720px) { .columns { column-count: 1; } }

.brief {
  break-inside: avoid;
  border: 1px solid #d7cfbb;
  background: #faf8f1;
  padding: 14px 16px;
  margin: 0 0 20px;
}
.brief.note { background: #f0ecdf; }
.brief.fail { border-style: dashed; }

.headline {
  font-size: 22px;
  font-weight: 800;
  line-height: 1.15;
  margin: 2px 0 6px;
}
.headline.editors { font-size: 18px; font-style: italic; }
.byline {
  font-variant: small-caps;
  letter-spacing: 0.05em;
  font-size: 12px;
  color: var(--muted);
  border-bottom: 1px solid #d7cfbb;
  padding-bottom: 6px;
  margin-bottom: 8px;
}
.story {
  font-size: 15px;
  text-align: justify;
  hyphens: auto;
  margin: 0 0 10px;
}
.story::first-letter {
  /* subtle drop-cap flourish on published briefs */
  font-size: 1em;
}
.brief:not(.note) .story::first-letter {
  initial-letter: 2;
  font-weight: 700;
  margin-right: 2px;
}

.ticket {
  margin: 10px 0;
  padding: 10px 12px;
  border-left: 4px solid var(--accent);
  background: #efe9da;
  font-size: 13px;
  line-height: 1.6;
}
.ticket .tt, .tldr .tt { color: var(--accent); font-weight: 800; letter-spacing: 0.03em; }
.ticket .meter { color: var(--muted); letter-spacing: 0.05em; }

.sources { font-size: 12px; margin-top: 8px; }
.sources-label {
  font-variant: small-caps;
  letter-spacing: 0.1em;
  font-weight: 700;
  color: var(--muted);
}
.sources ul { margin: 4px 0 0; padding-left: 18px; }
.sources a { color: var(--quiet-blue); text-decoration: none; border-bottom: 1px dotted var(--quiet-blue); word-break: break-word; }
.sources a:hover { text-decoration: underline; }

/* Colophon */
.colophon {
  margin-top: 24px;
  border-top: 3px double var(--rule);
  padding-top: 12px;
  font-size: 12px;
  color: var(--muted);
}
.colophon .imprint { font-variant: small-caps; letter-spacing: 0.05em; }

/* Print: it's a newspaper — let it leave the screen */
@media print {
  body { background: #fff; padding: 0; }
  .paper { box-shadow: none; border: none; max-width: 100%; padding: 0.25in; }
  .brief { page-break-inside: avoid; }
  .sources a { color: inherit; border-bottom: none; }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_escapes_html_metacharacters() {
        assert_eq!(
            esc(r#"<b>&"quote"'</b>"#),
            "&lt;b&gt;&amp;&quot;quote&quot;&#39;&lt;/b&gt;"
        );
    }

    #[test]
    fn fmt_price_groups_thousands() {
        assert_eq!(fmt_price(6234.5), "6,234.50");
        assert_eq!(fmt_price(109250.1), "109,250.10");
        assert_eq!(fmt_price(4.4), "4.40");
        assert_eq!(fmt_price(-1234.567), "-1,234.57");
        assert_eq!(fmt_price(0.0), "0.00");
    }

    #[test]
    fn meter_rounds_to_nearest_block() {
        assert_eq!(confidence_meter(62), "▮▮▮▮▮▮▯▯▯▯");
        assert_eq!(confidence_meter(99), "▮▮▮▮▮▮▮▮▮▮");
        assert_eq!(confidence_meter(4), "▯▯▯▯▯▯▯▯▯▯");
        assert_eq!(confidence_meter(5), "▮▯▯▯▯▯▯▯▯▯");
    }

    #[test]
    fn roman_numerals() {
        assert_eq!(roman(1), "I");
        assert_eq!(roman(4), "IV");
        assert_eq!(roman(9), "IX");
        assert_eq!(roman(14), "XIV");
        assert_eq!(roman(2026), "MMXXVI");
    }

    #[test]
    fn json_edition_has_stable_shape() {
        use crate::model::{Brief, Desk, DeskOutcome, DeskReport, Edition, TapeEntry};
        let edition = Edition {
            generated_at: "2026-07-04T09:00:00-05:00".into(),
            date_line: "Saturday, July 4, 2026".into(),
            edition_time: "9:00 AM".into(),
            masthead_meta: "Vol. I — No. 185".into(),
            desks: vec![
                DeskReport {
                    desk: Desk {
                        section: "TEST".into(),
                        focus: "f".into(),
                    },
                    outcome: DeskOutcome::Published(Box::new(Brief {
                        qualifies: true,
                        confidence: 62,
                        ticker: "DEMO".into(),
                        note: String::new(),
                        headline: "H".into(),
                        dateline: String::new(),
                        asset_name: String::new(),
                        intervention: String::new(),
                        window: String::new(),
                        story: String::new(),
                        entry: String::new(),
                        targets: String::new(),
                        stop: String::new(),
                        invalidation: String::new(),
                        time_stop: String::new(),
                        thesis_tag: String::new(),
                        sources: vec![],
                    })),
                },
                DeskReport {
                    desk: Desk {
                        section: "QUIET".into(),
                        focus: "f".into(),
                    },
                    outcome: DeskOutcome::NoTrade("nothing".into()),
                },
            ],
            tape: vec![TapeEntry {
                symbol: "^VIX".into(),
                label: "VIX".into(),
                last: 22.5,
                change_pct: 1.0,
            }],
            weather: Some("Cloudy".into()),
        };
        let doc: serde_json::Value = serde_json::from_str(&edition.to_json()).unwrap();
        assert_eq!(doc["schema_version"], 1);
        assert_eq!(doc["counts"]["published"], 1);
        assert_eq!(doc["counts"]["no_trade"], 1);
        assert_eq!(doc["lead_section"], "TEST");
        assert_eq!(doc["desks"][0]["status"], "published");
        assert_eq!(doc["desks"][0]["brief"]["ticker"], "DEMO");
        assert_eq!(doc["desks"][1]["status"], "no_trade");
        assert!(doc["desks"][1].get("brief").is_none());
        assert_eq!(doc["tape"][0]["symbol"], "^VIX");
    }
}
