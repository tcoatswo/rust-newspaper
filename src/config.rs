//! Layered configuration: **defaults < `config.toml` < environment variables**.
//!
//! Embedders construct [`Config`] directly (all fields are public) or call
//! [`Config::load`] to get the same file+env resolution the CLI uses. Secrets
//! are accepted from the file for convenience but the environment is the
//! recommended channel — `config.toml` is git-ignored either way.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde::Deserialize;

use crate::model::{Desk, TapeSymbol};

/// Default masthead tape: broad indices, vol, rates, commodities, crypto.
pub const DEFAULT_TAPE: &str = "^GSPC:S&P 500,^IXIC:Nasdaq,^DJI:Dow,^TNX:US 10-Yr,^VIX:VIX,CL=F:WTI Crude,GC=F:Gold,BTC-USD:Bitcoin";

/// Default chat-completion endpoint (any OpenAI-compatible endpoint works).
pub const DEFAULT_API_BASE_URL: &str = "https://api.perplexity.ai/chat/completions";

/// Default quote endpoint (Yahoo Finance chart API).
pub const DEFAULT_QUOTE_BASE_URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart";

/// The annotated `config.example.toml`, embedded so `--print-example-config`
/// always matches the code that parses it.
pub const EXAMPLE_CONFIG: &str = include_str!("../config.example.toml");

/// Runtime configuration for one edition. Every field has a sensible default
/// except `api_key`, which is required — without a live, search-grounded model
/// this tool has no honest source of data and refuses to run rather than emit
/// fabricated trades.
#[derive(Debug, Clone)]
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub timeout: Duration,
    /// Extra attempts after the first on 429 / 5xx / transport errors.
    pub retries: u32,
    /// `None` disables an output; at least one must be set for [`crate::run`].
    pub html_output: Option<String>,
    pub md_output: Option<String>,
    /// Structured JSON edition — the machine/agent interface.
    pub json_output: Option<String>,
    /// Directory that receives a dated copy of each HTML edition.
    pub archive_dir: Option<String>,
    /// Yahoo-style chart endpoint for the masthead quote tape.
    pub quote_base_url: String,
    /// Symbols on the tape, in print order. Empty disables the tape.
    pub tape: Vec<TapeSymbol>,
    /// The editorial line-up; one concurrent API call per desk.
    pub desks: Vec<Desk>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            base_url: DEFAULT_API_BASE_URL.to_string(),
            model: "sonar-reasoning".to_string(),
            temperature: 0.2,
            max_tokens: 1400,
            timeout: Duration::from_secs(90),
            retries: 2,
            html_output: Some("newspaper.html".to_string()),
            md_output: None,
            json_output: None,
            archive_dir: None,
            quote_base_url: DEFAULT_QUOTE_BASE_URL.to_string(),
            tape: parse_tape_spec(DEFAULT_TAPE),
            desks: default_desks(),
        }
    }
}

// ---------------------------------------------------------------------------
// File schema (config.toml)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    api: Option<FileApi>,
    output: Option<FileOutput>,
    tape: Option<FileTape>,
    #[serde(default)]
    desks: Vec<Desk>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileApi {
    key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
    timeout_secs: Option<u64>,
    retries: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileOutput {
    html: Option<String>,
    markdown: Option<String>,
    json: Option<String>,
    archive_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileTape {
    quote_base_url: Option<String>,
    /// "SYMBOL:Label" strings, e.g. `"^GSPC:S&P 500"`.
    symbols: Option<Vec<String>>,
}

impl Config {
    /// Resolve configuration with the CLI's precedence:
    /// built-in defaults, then `config.toml` (explicit path > `$NEWS_CONFIG` >
    /// `./config.toml` if present), then environment variables on top.
    pub fn load(explicit_path: Option<&Path>) -> Result<Self> {
        let mut config = Config::default();

        if let Some(path) = resolve_config_path(explicit_path) {
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read config file {}", path.display()))?;
            let file: FileConfig = toml::from_str(&raw)
                .with_context(|| format!("failed to parse {}", path.display()))?;
            config.apply_file(file);
        }

        config.apply_env();
        config.validate()?;
        Ok(config)
    }

    fn apply_file(&mut self, file: FileConfig) {
        if let Some(api) = file.api {
            if let Some(v) = non_empty(api.key) {
                self.api_key = v;
            }
            if let Some(v) = non_empty(api.base_url) {
                self.base_url = v;
            }
            if let Some(v) = non_empty(api.model) {
                self.model = v;
            }
            if let Some(v) = api.temperature {
                self.temperature = v;
            }
            if let Some(v) = api.max_tokens {
                self.max_tokens = v;
            }
            if let Some(v) = api.timeout_secs {
                self.timeout = Duration::from_secs(v);
            }
            if let Some(v) = api.retries {
                self.retries = v;
            }
        }
        if let Some(out) = file.output {
            // Empty string in the file explicitly disables an output.
            if let Some(v) = out.html {
                self.html_output = non_empty(Some(v));
            }
            if let Some(v) = out.markdown {
                self.md_output = non_empty(Some(v));
            }
            if let Some(v) = out.json {
                self.json_output = non_empty(Some(v));
            }
            if let Some(v) = out.archive_dir {
                self.archive_dir = non_empty(Some(v));
            }
        }
        if let Some(tape) = file.tape {
            if let Some(v) = non_empty(tape.quote_base_url) {
                self.quote_base_url = v;
            }
            if let Some(symbols) = tape.symbols {
                self.tape = parse_tape_spec(&symbols.join(","));
            }
        }
        if !file.desks.is_empty() {
            self.desks = file.desks;
        }
    }

    fn apply_env(&mut self) {
        if let Some(v) = first_env(&["PERPLEXITY_API_KEY", "NEWS_API_KEY", "OPENAI_API_KEY"]) {
            self.api_key = v;
        }
        if let Some(v) = env_non_empty("NEWS_API_BASE_URL") {
            self.base_url = v;
        }
        if let Some(v) = env_non_empty("NEWS_API_MODEL") {
            self.model = v;
        }
        if let Some(v) = env_parse::<f32>("NEWS_TEMPERATURE") {
            self.temperature = v;
        }
        if let Some(v) = env_parse::<u32>("NEWS_MAX_TOKENS") {
            self.max_tokens = v;
        }
        if let Some(v) = env_parse::<u64>("NEWS_TIMEOUT_SECS") {
            self.timeout = Duration::from_secs(v);
        }
        if let Some(v) = env_parse::<u32>("NEWS_RETRIES") {
            self.retries = v;
        }
        // For outputs, a set-but-empty env var explicitly disables the output.
        if let Ok(v) = std::env::var("NEWS_OUTPUT") {
            self.html_output = non_empty(Some(v));
        }
        if let Ok(v) = std::env::var("NEWS_OUTPUT_MD") {
            self.md_output = non_empty(Some(v));
        }
        if let Ok(v) = std::env::var("NEWS_OUTPUT_JSON") {
            self.json_output = non_empty(Some(v));
        }
        if let Ok(v) = std::env::var("NEWS_ARCHIVE_DIR") {
            self.archive_dir = non_empty(Some(v));
        }
        if let Some(v) = env_non_empty("NEWS_QUOTE_BASE_URL") {
            self.quote_base_url = v;
        }
        if let Ok(v) = std::env::var("NEWS_TAPE_SYMBOLS") {
            self.tape = parse_tape_spec(&v); // empty string disables the tape
        }
    }

    /// Check the invariants [`crate::run`] depends on. Called by
    /// [`Config::load`]; call it yourself if you build a `Config` by hand.
    pub fn validate(&self) -> Result<()> {
        if self.api_key.trim().is_empty() {
            return Err(anyhow!(
                "no API key configured. Set PERPLEXITY_API_KEY (or NEWS_API_KEY / \
                 OPENAI_API_KEY) in the environment, or `key` under [api] in \
                 config.toml, to a search-grounded chat-completion key. \
                 This tool will not fabricate market data without one."
            ));
        }
        if self.desks.is_empty() {
            return Err(anyhow!("no desks configured — the paper would be empty"));
        }
        if self.html_output.is_none()
            && self.md_output.is_none()
            && self.json_output.is_none()
            && self.archive_dir.is_none()
        {
            return Err(anyhow!(
                "all outputs are disabled — enable at least one of html/markdown/json/archive_dir"
            ));
        }
        Ok(())
    }
}

/// Explicit path > `$NEWS_CONFIG` > `./config.toml` if it exists > none.
fn resolve_config_path(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    if let Some(p) = env_non_empty("NEWS_CONFIG") {
        return Some(PathBuf::from(p));
    }
    let default = PathBuf::from("config.toml");
    default.exists().then_some(default)
}

/// The default editorial line-up. Keep beats orthogonal so briefs don't
/// duplicate one another; the analyst prompt caps chains-per-event, this caps
/// events-per-edition by construction.
pub fn default_desks() -> Vec<Desk> {
    let beats = [
        (
            "RATES & MACRO",
            "central-bank policy, sovereign yields, inflation prints, and FX",
        ),
        (
            "ENERGY & COMMODITIES",
            "crude, natural gas, metals, agriculture, and shipping",
        ),
        (
            "TECHNOLOGY & SEMICONDUCTORS",
            "semis, AI infrastructure, mega-cap tech, and hardware supply chains",
        ),
        (
            "GEOPOLITICS & DEFENSE",
            "conflict, sanctions, elections, trade policy, and defense contractors",
        ),
        (
            "DIGITAL ASSETS",
            "crypto majors, ETFs, regulation, and on-chain catalysts",
        ),
    ];
    beats
        .iter()
        .map(|(section, focus)| Desk {
            section: section.to_string(),
            focus: focus.to_string(),
        })
        .collect()
}

/// Parse `"SYM:Label,SYM:Label"` into tape symbols. A bare `SYM` uses itself as
/// the label; empty items are skipped, so an empty spec disables the tape.
pub fn parse_tape_spec(spec: &str) -> Vec<TapeSymbol> {
    spec.split(',')
        .filter_map(|item| {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            let (sym, label) = item.split_once(':').unwrap_or((item, item));
            let sym = sym.trim();
            let label = label.trim();
            if sym.is_empty() {
                return None;
            }
            Some(TapeSymbol {
                symbol: sym.to_string(),
                label: if label.is_empty() { sym } else { label }.to_string(),
            })
        })
        .collect()
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.trim().is_empty())
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn env_parse<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

/// Return the value of the first environment variable that is set and non-empty.
fn first_env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .filter_map(|n| std::env::var(n).ok())
        .find(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tape_spec_parses_labels_and_skips_empties() {
        let tape = parse_tape_spec("^GSPC:S&P 500, BTC-USD ,,:bad,^VIX:VIX");
        assert_eq!(tape.len(), 3);
        assert_eq!(tape[0].symbol, "^GSPC");
        assert_eq!(tape[0].label, "S&P 500");
        assert_eq!(tape[1].symbol, "BTC-USD");
        assert_eq!(tape[1].label, "BTC-USD"); // bare symbol labels itself
        assert_eq!(tape[2].symbol, "^VIX");
        assert!(parse_tape_spec("").is_empty()); // empty spec disables tape
    }

    #[test]
    fn example_config_parses_and_matches_schema() {
        // The committed example must always deserialize against FileConfig —
        // this is the contract --print-example-config hands to users/agents.
        let file: FileConfig = toml::from_str(EXAMPLE_CONFIG).expect("example config must parse");
        let mut config = Config::default();
        config.apply_file(file);
        assert!(!config.desks.is_empty());
        assert!(!config.tape.is_empty());
    }

    #[test]
    fn file_empty_string_disables_output() {
        let file: FileConfig =
            toml::from_str("[output]\nhtml = \"\"\njson = \"edition.json\"").unwrap();
        let mut config = Config::default();
        config.apply_file(file);
        assert_eq!(config.html_output, None);
        assert_eq!(config.json_output.as_deref(), Some("edition.json"));
    }

    #[test]
    fn validate_rejects_empty_key_and_no_outputs() {
        let mut config = Config::default();
        assert!(config.validate().is_err()); // no key
        config.api_key = "k".into();
        assert!(config.validate().is_ok());
        config.html_output = None;
        config.md_output = None;
        config.json_output = None;
        config.archive_dir = None;
        assert!(config.validate().is_err()); // no outputs
    }

    #[test]
    fn unknown_config_keys_are_rejected() {
        // Typos in config.toml should fail loudly, not be silently ignored.
        let bad: Result<FileConfig, _> = toml::from_str("[api]\nkye = \"oops\"");
        assert!(bad.is_err());
    }
}
