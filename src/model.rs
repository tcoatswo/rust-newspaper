//! Domain types: desks, briefs, tape entries, and the composed `Edition` —
//! plus the small pieces of editorial logic (lead selection, correlated-risk
//! detection, market weather) that operate on them.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// A single market beat. Each desk becomes one concurrent API call and, on
/// success, one column in the paper. Configure the line-up via `[[desks]]` in
/// `config.toml`; defaults live in [`crate::config::default_desks`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Desk {
    /// Section rubric printed above the column, e.g. "RATES & MACRO".
    pub section: String,
    /// The beat handed to the model to keep desks from colliding on one event.
    pub focus: String,
}

/// One symbol requested for the masthead tape: `symbol` is the API id,
/// `label` the print name ("^GSPC" → "S&P 500").
#[derive(Debug, Clone, PartialEq)]
pub struct TapeSymbol {
    pub symbol: String,
    pub label: String,
}

/// One resolved quote on the tape.
#[derive(Debug, Clone, Serialize)]
pub struct TapeEntry {
    pub symbol: String,
    pub label: String,
    pub last: f64,
    pub change_pct: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
}

/// The analyst's JSON reply. Every field defaults so a partial reply degrades
/// gracefully instead of failing to deserialize.
#[derive(Debug, Serialize, Deserialize)]
pub struct Brief {
    #[serde(default = "default_true")]
    pub qualifies: bool,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub headline: String,
    #[serde(default)]
    pub dateline: String,
    #[serde(default)]
    pub ticker: String,
    #[serde(default)]
    pub asset_name: String,
    #[serde(default)]
    pub intervention: String,
    #[serde(default)]
    pub window: String,
    #[serde(default)]
    pub story: String,
    #[serde(default)]
    pub entry: String,
    #[serde(default)]
    pub targets: String,
    #[serde(default)]
    pub stop: String,
    #[serde(default)]
    pub invalidation: String,
    #[serde(default)]
    pub time_stop: String,
    #[serde(default)]
    pub confidence: u8,
    #[serde(default)]
    pub thesis_tag: String,
    #[serde(default)]
    pub sources: Vec<Source>,
}

fn default_true() -> bool {
    true
}

/// What the reduce phase stores per desk: a real brief, an explicit "no trade"
/// note, or a hard failure. This is the error string flowing through the
/// pipeline instead of a panic.
pub enum DeskOutcome {
    // `Brief` is boxed so the enum stays small (it otherwise dwarfs the string
    // variants) — the outcomes are moved around a fair bit during reduce.
    Published(Box<Brief>),
    NoTrade(String),
    Failed(String),
}

/// One desk's result, tagged with its desk so the paper stays ordered.
pub struct DeskReport {
    pub desk: Desk,
    pub outcome: DeskOutcome,
}

/// The fully composed edition — the output of [`crate::compose`] and the input
/// to every renderer (`to_html`, `to_markdown`, `to_json`).
pub struct Edition {
    /// RFC 3339 timestamp of composition (machine-readable).
    pub generated_at: String,
    /// "Friday, July 4, 2026" (print dateline).
    pub date_line: String,
    /// "9:12 AM EST" (print edition time).
    pub edition_time: String,
    /// "Vol. I — No. 185" — volume by year, number by day-of-year.
    pub masthead_meta: String,
    pub desks: Vec<DeskReport>,
    pub tape: Vec<TapeEntry>,
    /// VIX-derived weather line, when the VIX made the tape.
    pub weather: Option<String>,
}

impl Edition {
    pub fn published_briefs(&self) -> impl Iterator<Item = (&Desk, &Brief)> {
        self.desks.iter().filter_map(|d| match &d.outcome {
            DeskOutcome::Published(b) => Some((&d.desk, b.as_ref())),
            _ => None,
        })
    }

    /// Published briefs in conviction order (highest confidence first) — the
    /// order the above-the-fold summary reads in, lead on top. Stable, so ties
    /// keep desk order.
    pub fn briefs_by_conviction(&self) -> Vec<&Brief> {
        let mut briefs: Vec<&Brief> = self.published_briefs().map(|(_, b)| b).collect();
        briefs.sort_by_key(|b| std::cmp::Reverse(b.confidence));
        briefs
    }

    pub fn correlated_note(&self) -> Option<String> {
        let tickers: Vec<String> = self
            .published_briefs()
            .map(|(_, b)| b.ticker.clone())
            .collect();
        correlated_risk_note(&tickers)
    }

    /// Index of the front-page lead in `desks`, if any brief published.
    pub fn lead_index(&self) -> Option<usize> {
        lead_index(&self.desks)
    }
}

/// Pick the front-page lead: the published brief with the highest calibrated
/// confidence. Ties go to the earlier desk (stable, like a real slot order).
pub fn lead_index(desks: &[DeskReport]) -> Option<usize> {
    let mut best: Option<(usize, u8)> = None;
    for (i, d) in desks.iter().enumerate() {
        if let DeskOutcome::Published(b) = &d.outcome {
            if best.map(|(_, c)| b.confidence > c).unwrap_or(true) {
                best = Some((i, b.confidence));
            }
        }
    }
    best.map(|(i, _)| i)
}

/// If two or more briefs converge on the same ticker they are one bet wearing
/// two hats — surface that above the fold instead of letting the reader
/// double-size into it.
pub fn correlated_risk_note(tickers: &[String]) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for t in tickers {
        let key = t.trim().to_uppercase();
        if !key.is_empty() {
            *counts.entry(key).or_default() += 1;
        }
    }
    let mut dupes: Vec<(String, usize)> = counts.into_iter().filter(|(_, n)| *n > 1).collect();
    if dupes.is_empty() {
        return None;
    }
    dupes.sort();
    let parts: Vec<String> = dupes
        .iter()
        .map(|(t, n)| format!("{t} appears in {n} briefs"))
        .collect();
    Some(format!(
        "Correlated risk: {} — these positions share exposure to the same underlying; \
         size them as one bet, not several.",
        parts.join("; ")
    ))
}

/// Classic broadsheet "shipping weather" line, driven by the real VIX level —
/// a data-backed flourish, not decoration.
pub fn market_weather(vix: f64) -> &'static str {
    match vix {
        v if v < 13.0 => "Set Fair — Glassy Seas",
        v if v < 17.0 => "Fair, Light Chop",
        v if v < 25.0 => "Cloudy, Choppy Swells",
        v if v < 35.0 => "Squalls Likely — Reef the Sails",
        _ => "Storm Warning — Batten Down",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk(i: usize) -> Desk {
        Desk {
            section: format!("SECTION {i}"),
            focus: "focus".to_string(),
        }
    }

    fn brief(conf: u8) -> DeskOutcome {
        DeskOutcome::Published(Box::new(Brief {
            qualifies: true,
            confidence: conf,
            note: String::new(),
            headline: String::new(),
            dateline: String::new(),
            ticker: String::new(),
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
        }))
    }

    #[test]
    fn lead_is_highest_confidence_first_on_ties() {
        let desks = vec![
            DeskReport {
                desk: desk(0),
                outcome: brief(62),
            },
            DeskReport {
                desk: desk(1),
                outcome: DeskOutcome::NoTrade("n".into()),
            },
            DeskReport {
                desk: desk(2),
                outcome: brief(71),
            },
            DeskReport {
                desk: desk(3),
                outcome: brief(71),
            }, // tie → earlier wins
        ];
        assert_eq!(lead_index(&desks), Some(2));
        let empty: Vec<DeskReport> = vec![];
        assert_eq!(lead_index(&empty), None);
    }

    #[test]
    fn correlated_note_flags_duplicates_case_insensitively() {
        let tickers = vec!["DEMO".to_string(), "demo ".to_string(), "OTHER".to_string()];
        let note = correlated_risk_note(&tickers).expect("should flag DEMO");
        assert!(note.contains("DEMO appears in 2 briefs"));
        assert!(correlated_risk_note(&["A".to_string(), "B".to_string()]).is_none());
        assert!(correlated_risk_note(&[]).is_none());
    }

    #[test]
    fn weather_bands_are_monotonic() {
        assert_eq!(market_weather(11.0), "Set Fair — Glassy Seas");
        assert_eq!(market_weather(15.0), "Fair, Light Chop");
        assert_eq!(market_weather(20.0), "Cloudy, Choppy Swells");
        assert_eq!(market_weather(30.0), "Squalls Likely — Reef the Sails");
        assert_eq!(market_weather(50.0), "Storm Warning — Batten Down");
    }
}
