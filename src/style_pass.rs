//! Built-in engine for Zinsser's Vale-format style rules.
//!
//! The rules stay in Vale's YAML format (`styles/Zinsser/*.yml`), so the same
//! files work with Vale itself. This engine implements the two rule types the
//! bundled rules use, `existence` and `substitution`, with Vale's matching
//! semantics:
//!
//! - tokens (or swap keys) form one alternation wrapped in `\b(?:...)\b`, and
//!   the first alternative that matches at a position wins;
//! - `ignorecase: true` adds `(?i)`;
//! - `exceptions` are tested against the matched text, not the sentence;
//! - matches may span inline markup and soft line breaks, and are reported at
//!   the line and character column where they start;
//! - code blocks, inline code, HTML and link destinations are not checked.
//!
//! Other rule types (`script`, `sequence`, ...) are skipped here. Zinsser
//! implements its one script rule (CadenceMonotony) natively, and projects
//! that need other rule types can still run Vale; see `vale_config`.

use crate::markdown::{extract_style_blocks, LineIndex};
use crate::types::{Diagnostic, Severity};
use anyhow::{anyhow, Context, Result};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use yaml_rust2::{Yaml, YamlLoader};

/// Name of the style the bundled rules belong to.
pub const STYLE: &str = "Zinsser";

/// Bundled rule files: the same bytes `zinsser init` installs.
pub const BUNDLED_RULES: [(&str, &str); 9] = [
    ("AI_Tells", include_str!("../styles/Zinsser/AI_Tells.yml")),
    (
        "CadenceMonotony",
        include_str!("../styles/Zinsser/CadenceMonotony.yml"),
    ),
    ("Clutter", include_str!("../styles/Zinsser/Clutter.yml")),
    ("Greybeard", include_str!("../styles/Zinsser/Greybeard.yml")),
    ("Hedging", include_str!("../styles/Zinsser/Hedging.yml")),
    (
        "Nominalizations",
        include_str!("../styles/Zinsser/Nominalizations.yml"),
    ),
    (
        "PassiveVoice",
        include_str!("../styles/Zinsser/PassiveVoice.yml"),
    ),
    ("Puffery", include_str!("../styles/Zinsser/Puffery.yml")),
    (
        "WeaselWords",
        include_str!("../styles/Zinsser/WeaselWords.yml"),
    ),
];

enum Kind {
    Existence {
        pattern: Regex,
        exceptions: Option<Regex>,
    },
    Substitution {
        pattern: Regex,
        exceptions: Option<Regex>,
        /// Each swap key anchored to the whole match, with its replacement.
        swaps: Vec<(Regex, String)>,
    },
}

/// Rules Zinsser implements natively elsewhere (the cadence pass), so neither
/// this engine nor Vale needs to run them.
pub const NATIVE_RULES: [&str; 1] = ["CadenceMonotony"];

/// Result of reading one rule file.
pub enum ParseOutcome {
    /// The engine runs this rule exactly as Vale would.
    Rule(StyleRule),
    /// Only Vale can run this rule faithfully; the string says why.
    NeedsVale(String),
}

pub struct StyleRule {
    /// `Style.Rule`, matching Vale's `Check` field.
    pub name: String,
    severity: Severity,
    message: String,
    kind: Kind,
}

fn severity_of(level: Option<&str>) -> Severity {
    match level {
        Some("error") => Severity::Error,
        Some("suggestion") => Severity::Suggestion,
        // Vale's default level is warning.
        _ => Severity::Warning,
    }
}

fn case_flag(ignorecase: bool) -> &'static str {
    if ignorecase {
        "(?i)"
    } else {
        ""
    }
}

/// Name a YAML value's type for an error message, so a type mismatch says
/// what was actually found instead of looking identical to a missing key.
fn yaml_type_name(value: &Yaml) -> &'static str {
    match value {
        Yaml::Real(_) => "a float",
        Yaml::Integer(_) => "an integer",
        Yaml::String(_) => "a string",
        Yaml::Boolean(_) => "a boolean",
        Yaml::Array(_) => "a list",
        Yaml::Hash(_) => "a mapping",
        Yaml::Alias(_) => "an alias",
        Yaml::Null => "null",
        Yaml::BadValue => "missing",
    }
}

/// A `substitution` rule's `swap` replacement for one key: a string or
/// integer, exactly like a token entry. A wrong-typed value used to
/// silently become an empty string, which then reached the user directly in
/// the printed message (round-5 bug-bash #20).
fn swap_value(value: &Yaml, key: &str, name: &str) -> Result<String> {
    match value {
        Yaml::String(s) => Ok(s.clone()),
        Yaml::Integer(i) => Ok(i.to_string()),
        other => Err(anyhow!(
            "{name}: swap value for {key:?} must be a string or integer, got {}",
            yaml_type_name(other)
        )),
    }
}

/// Read a YAML sequence field (`tokens`, `raw`, `exceptions`). A missing key
/// is an empty list (every caller already treats that as "none given"); a
/// present key that is not a list, or a list entry that is not a string or
/// integer, is an error rather than a silent drop, so a plausible mistake
/// (an un-dashed entry, a mapping where a scalar was meant) is reported
/// instead of quietly losing coverage.
fn strings(value: &Yaml, field: &str, name: &str) -> Result<Vec<String>> {
    match value {
        Yaml::BadValue => Ok(Vec::new()),
        Yaml::Array(items) => items
            .iter()
            .map(|item| match item {
                Yaml::String(s) => Ok(s.clone()),
                Yaml::Integer(i) => Ok(i.to_string()),
                other => Err(anyhow!(
                    "{name}: `{field}` entry must be a string, got {}",
                    yaml_type_name(other)
                )),
            })
            .collect(),
        other => Err(anyhow!(
            "{name}: `{field}` must be a list, got {}",
            yaml_type_name(other)
        )),
    }
}

fn alternation(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("(?:{item})"))
        .collect::<Vec<_>>()
        .join("|")
}

fn exceptions_regex(doc: &Yaml, ignorecase: bool, rule: &str) -> Result<Option<Regex>> {
    let items = strings(&doc["exceptions"], "exceptions", rule)?;
    if items.is_empty() {
        return Ok(None);
    }
    let source = format!("{}(?:{})", case_flag(ignorecase), alternation(&items));
    Regex::new(&source)
        .map(Some)
        .with_context(|| format!("{rule}: invalid exceptions regex"))
}

impl StyleRule {
    /// Parse one Vale rule file. Rules the engine cannot reproduce exactly are
    /// returned as `NeedsVale` instead of being approximated.
    pub fn parse(style: &str, rule: &str, yaml: &str) -> Result<ParseOutcome> {
        let name = format!("{style}.{rule}");
        let docs =
            YamlLoader::load_from_str(yaml).with_context(|| format!("{name}: invalid YAML"))?;
        let doc = docs
            .first()
            .ok_or_else(|| anyhow!("{name}: empty rule file"))?;
        let ignorecase = match &doc["ignorecase"] {
            Yaml::BadValue => false,
            Yaml::Boolean(b) => *b,
            other => {
                return Err(anyhow!(
                    "{name}: `ignorecase` must be a boolean, got {}",
                    yaml_type_name(other)
                ))
            }
        };
        let message = doc["message"].as_str().unwrap_or("").to_string();
        let severity = severity_of(doc["level"].as_str());
        let flag = case_flag(ignorecase);
        // `nonword: true` drops Vale's \b...\b wrapping around the tokens.
        let nonword = doc["nonword"].as_bool().unwrap_or(false);
        // Only the default scope (`text`, the whole prose) is implemented.
        // A missing key defaults to `text`, same as Vale; a present key of
        // the wrong type is an error rather than silently running the rule
        // unrestricted (round-5 bug-bash #20).
        match &doc["scope"] {
            Yaml::BadValue => {}
            Yaml::String(scope) if scope == "text" => {}
            Yaml::String(scope) => return Ok(ParseOutcome::NeedsVale(format!("scope `{scope}`"))),
            Yaml::Array(_) => return Ok(ParseOutcome::NeedsVale("a scope list".to_string())),
            other => {
                return Err(anyhow!(
                    "{name}: `scope` must be a string or a list, got {}",
                    yaml_type_name(other)
                ))
            }
        }

        let kind = match &doc["extends"] {
            Yaml::String(s) if s == "existence" => {
                let tokens = strings(&doc["tokens"], "tokens", &name)?;
                let raw = strings(&doc["raw"], "raw", &name)?;
                if tokens.is_empty() && raw.is_empty() {
                    return Err(anyhow!("{name}: existence rule has no tokens or raw"));
                }
                // Vale's construction: the token group (word-bounded unless
                // nonword, and empty when there are no tokens) followed directly
                // by the raw pieces joined with nothing between them.
                let token_group = if tokens.is_empty() {
                    String::from("(?:)")
                } else if nonword {
                    format!("(?:{})", alternation(&tokens))
                } else {
                    format!(r"(?:\b(?:{})\b)", alternation(&tokens))
                };
                let source = format!("{flag}{token_group}{}", raw.concat());
                Kind::Existence {
                    pattern: Regex::new(&source)
                        .with_context(|| format!("{name}: invalid token regex"))?,
                    exceptions: exceptions_regex(doc, ignorecase, &name)?,
                }
            }
            Yaml::String(s) if s == "substitution" => {
                let swap = doc["swap"]
                    .as_hash()
                    .ok_or_else(|| anyhow!("{name}: substitution rule has no swap map"))?;
                let mut keys = Vec::new();
                let mut swaps = Vec::new();
                for (key, value) in swap {
                    let key = key
                        .as_str()
                        .ok_or_else(|| anyhow!("{name}: non-string swap key"))?;
                    let replacement = swap_value(value, key, &name)?;
                    let anchored = Regex::new(&format!("{flag}^(?:{key})$"))
                        .with_context(|| format!("{name}: invalid swap key {key:?}"))?;
                    keys.push(key.to_string());
                    swaps.push((anchored, replacement));
                }
                let source = if nonword {
                    format!("{flag}(?:{})", alternation(&keys))
                } else {
                    format!(r"{flag}\b(?:{})\b", alternation(&keys))
                };
                Kind::Substitution {
                    pattern: Regex::new(&source)
                        .with_context(|| format!("{name}: invalid swap regex"))?,
                    exceptions: exceptions_regex(doc, ignorecase, &name)?,
                    swaps,
                }
            }
            Yaml::String(other) => {
                return Ok(ParseOutcome::NeedsVale(format!("rule type `{other}`")))
            }
            Yaml::BadValue => return Err(anyhow!("{name}: missing `extends`")),
            other => {
                return Err(anyhow!(
                    "{name}: `extends` must be a string, got {}",
                    yaml_type_name(other)
                ))
            }
        };
        Ok(ParseOutcome::Rule(Self {
            name,
            severity,
            message,
            kind,
        }))
    }

    /// Matches in one block of text (already run through `strip_invisible`):
    /// (start byte, matched text, message, fix).
    fn matches(&self, text: &str) -> Vec<(usize, String, String, Option<String>)> {
        let (pattern, exceptions) = match &self.kind {
            Kind::Existence {
                pattern,
                exceptions,
            } => (pattern, exceptions),
            Kind::Substitution {
                pattern,
                exceptions,
                ..
            } => (pattern, exceptions),
        };
        let mut out = Vec::new();
        for found in pattern.find_iter(text) {
            let matched = found.as_str();
            if exceptions.as_ref().is_some_and(|e| e.is_match(matched)) {
                continue;
            }
            match &self.kind {
                Kind::Existence { .. } => {
                    out.push((
                        found.start(),
                        matched.to_string(),
                        self.message.replacen("%s", matched, 1),
                        None,
                    ));
                }
                Kind::Substitution { swaps, .. } => {
                    let replacement = swaps
                        .iter()
                        .find(|(key, _)| key.is_match(matched))
                        .map(|(_, r)| r.clone())
                        .unwrap_or_default();
                    // Vale fills the first %s with the replacement and the
                    // second with the matched text.
                    let message = self
                        .message
                        .replacen("%s", &replacement, 1)
                        .replacen("%s", matched, 1);
                    out.push((
                        found.start(),
                        matched.to_string(),
                        message,
                        Some(replacement),
                    ));
                }
            }
        }
        out
    }
}

/// Zero-width joining/formatting characters and Unicode combining marks.
/// Both silently defeat `\b`-wrapped token matching: a zero-width character
/// inside a token breaks the literal substring, and the `regex` crate's
/// Unicode-aware `\w` class (which includes `\p{M}`, the Mark category)
/// means a combining mark merely touching a token also erases the `\b`
/// boundary at the token's real edge (round-5 bug-bash #17).
static INVISIBLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\u{200B}\u{200C}\u{200D}\u{2060}\u{FEFF}\p{M}]").unwrap());

/// Strip invisible characters from `text` for style-rule matching only,
/// returning the filtered copy plus a byte-offset map: `map[i]` is the byte
/// offset in `text` of the character at byte offset `i` in the filtered
/// copy (for every `i` in `0..=filtered.len()`). An empty map means nothing
/// was stripped, so the caller can use the original offset unchanged.
fn strip_invisible(text: &str) -> (String, Vec<usize>) {
    if !INVISIBLE.is_match(text) {
        return (text.to_string(), Vec::new());
    }
    let mut filtered = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    let mut last = 0;
    for found in INVISIBLE.find_iter(text) {
        filtered.push_str(&text[last..found.start()]);
        map.extend(last..found.start());
        last = found.end();
    }
    filtered.push_str(&text[last..]);
    map.extend(last..text.len());
    map.push(text.len());
    (filtered, map)
}

/// Map a byte offset found in `strip_invisible`'s filtered text back to the
/// original text it was filtered from.
fn unfiltered_offset(map: &[usize], offset: usize) -> usize {
    if map.is_empty() {
        offset
    } else {
        map[offset]
    }
}

/// Where the active rules came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleSource {
    Bundled,
    Project(PathBuf),
}

pub struct StylePass {
    rules: Vec<StyleRule>,
    pub source: RuleSource,
    /// Rules in the style that only Vale can run faithfully, with the reason.
    /// `check` hands these to an installed Vale; `score` leaves them out.
    pub needs_vale: Vec<HandOff>,
    /// Alerts below this level are dropped, like Vale's `MinAlertLevel`.
    min_level: Severity,
    /// Configuration this engine does not apply (for example `Vocab`), to be
    /// reported rather than ignored.
    pub unsupported_config: Vec<String>,
    /// Project files named after a rule Zinsser implements natively (see
    /// `NATIVE_RULES`) whose content differs from the bundled default: the
    /// custom content is never used, since Zinsser runs that check natively
    /// instead of through this engine (round-5 bug-bash #18).
    pub natively_skipped: Vec<String>,
    /// Project rule files that failed to load: `(rule name, error)`. Every
    /// other rule file, and every other pass, still runs; the caller decides
    /// how to surface these (round-5 bug-bash #9, #19).
    pub broken_rules: Vec<(String, String)>,
}

fn level_rank(severity: &Severity) -> u8 {
    match severity {
        Severity::Suggestion => 0,
        Severity::Warning => 1,
        Severity::Error => 2,
    }
}

/// A rule handed to Vale: `(Style.Rule, reason)`.
pub type HandOff = (String, String);

/// Sorts parsed rule-file outcomes into what ran, what Vale must run, and
/// what failed to load. A broken file no longer aborts the whole batch (see
/// `StyleRule::parse` outcomes by way of `ParseOutcome`/`Result`): every
/// outcome is inspected, so one bad file cannot hide a sibling's error
/// (round-5 bug-bash #9, #19).
fn collect(
    outcomes: impl IntoIterator<Item = (String, Result<ParseOutcome>)>,
) -> (Vec<StyleRule>, Vec<HandOff>, Vec<(String, String)>) {
    let mut rules = Vec::new();
    let mut needs_vale = Vec::new();
    let mut broken = Vec::new();
    for (rule, outcome) in outcomes {
        if NATIVE_RULES.contains(&rule.as_str()) {
            continue;
        }
        match outcome {
            Ok(ParseOutcome::Rule(parsed)) => rules.push(parsed),
            Ok(ParseOutcome::NeedsVale(reason)) => {
                needs_vale.push((format!("{STYLE}.{rule}"), reason))
            }
            Err(error) => broken.push((rule, format!("{error:?}"))),
        }
    }
    (rules, needs_vale, broken)
}

impl StylePass {
    pub fn bundled() -> Self {
        let (rules, needs_vale, broken) = collect(
            BUNDLED_RULES
                .iter()
                .map(|(rule, yaml)| (rule.to_string(), StyleRule::parse(STYLE, rule, yaml))),
        );
        assert!(
            needs_vale.is_empty(),
            "bundled rules must all run built in: {needs_vale:?}"
        );
        assert!(
            broken.is_empty(),
            "bundled rules must all parse: {broken:?}"
        );
        Self {
            rules,
            source: RuleSource::Bundled,
            needs_vale,
            min_level: Severity::Suggestion,
            unsupported_config: Vec::new(),
            natively_skipped: Vec::new(),
            broken_rules: Vec::new(),
        }
    }

    fn with_config(mut self, config: &ValeConfig) -> Self {
        if let Some(level) = &config.min_alert_level {
            self.min_level = severity_of(Some(level));
        }
        if !config.vocab.is_empty() {
            self.unsupported_config.push(format!(
                "Vocab = {} (accepted and rejected terms are applied by Vale only)",
                config.vocab.join(", ")
            ));
        }
        self
    }

    /// Rules for the project containing `anchor`: the project's own
    /// `<StylesPath>/Zinsser/*.yml` when its `.vale.ini` points at one,
    /// otherwise the bundled copies.
    pub fn for_project(anchor: &Path) -> Result<Self> {
        let Some(config) = vale_config(anchor) else {
            return Ok(Self::bundled());
        };
        let dir = config.styles_path.join(STYLE);
        if !dir.is_dir() {
            return Ok(Self::bundled().with_config(&config));
        }
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .with_context(|| format!("cannot read {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "yml" || x == "yaml"))
            .collect();
        entries.sort();
        let mut outcomes = Vec::new();
        let mut natively_skipped = Vec::new();
        for path in entries {
            let rule = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if NATIVE_RULES.contains(&rule.as_str()) {
                // Implemented natively (see `NATIVE_RULES`): this engine
                // never runs this file. Flag it only when its content was
                // actually changed from the bundled default, so a project
                // that never touched the file `zinsser init` wrote stays
                // quiet (round-5 bug-bash #18).
                if let Ok(text) = std::fs::read_to_string(&path) {
                    let is_default = BUNDLED_RULES
                        .iter()
                        .find(|(name, _)| *name == rule)
                        .is_some_and(|(_, bundled)| bundled.trim_end() == text.trim_end());
                    if !is_default {
                        natively_skipped.push(format!("{STYLE}.{rule}"));
                    }
                }
                continue;
            }
            let outcome = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))
                .and_then(|yaml| {
                    StyleRule::parse(STYLE, &rule, &yaml)
                        .with_context(|| format!("in {}", path.display()))
                });
            outcomes.push((rule, outcome));
        }
        let (rules, needs_vale, broken_rules) = collect(outcomes);
        Ok(Self {
            rules,
            source: RuleSource::Project(dir),
            needs_vale,
            min_level: Severity::Suggestion,
            unsupported_config: Vec::new(),
            natively_skipped,
            broken_rules,
        }
        .with_config(&config))
    }

    pub fn rule_names(&self) -> Vec<&str> {
        self.rules.iter().map(|r| r.name.as_str()).collect()
    }

    /// Lint Markdown `content`, reporting 1-based lines and character columns
    /// like Vale.
    pub fn check(&self, content: &str, file_path: &str) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        // Built once per file, not once per diagnostic (round-5 bug-bash #8).
        let line_index = LineIndex::new(content);
        for block in extract_style_blocks(content) {
            // Matched on a copy with invisible characters stripped, so a
            // zero-width or combining character next to a token cannot
            // silently defeat it (round-5 bug-bash #17); positions are
            // mapped back to `block.text` before reporting.
            let (filtered, offset_map) = strip_invisible(&block.text);
            for rule in &self.rules {
                if level_rank(&rule.severity) < level_rank(&self.min_level) {
                    continue;
                }
                for (start, _matched, message, fix) in rule.matches(&filtered) {
                    let original_start = unfiltered_offset(&offset_map, start);
                    let (line, column) =
                        line_index.line_column(content, block.source_offset(original_start));
                    diagnostics.push(Diagnostic {
                        file: file_path.to_string(),
                        line,
                        column,
                        severity: rule.severity.clone(),
                        rule_id: rule.name.clone(),
                        message,
                        suggested_fix: fix,
                    });
                }
            }
        }
        diagnostics
            .sort_by(|a, b| (a.line, a.column, &a.rule_id).cmp(&(b.line, b.column, &b.rule_id)));
        diagnostics
    }
}

/// The parts of a `.vale.ini` that Zinsser reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValeConfig {
    pub path: PathBuf,
    pub styles_path: PathBuf,
    /// Every style named in a `BasedOnStyles` line.
    pub based_on_styles: Vec<String>,
    pub min_alert_level: Option<String>,
    pub vocab: Vec<String>,
}

impl ValeConfig {
    /// Styles other than Zinsser's own, which only an installed Vale can run.
    pub fn external_styles(&self) -> Vec<&str> {
        self.based_on_styles
            .iter()
            .map(String::as_str)
            .filter(|s| *s != STYLE)
            .collect()
    }
}

/// Nearest `.vale.ini` at or above `anchor`, as Vale itself finds it.
pub fn vale_config(anchor: &Path) -> Option<ValeConfig> {
    let start = if anchor.is_dir() {
        anchor.to_path_buf()
    } else {
        anchor.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    let start = if start.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        start
    };
    let start = start.canonicalize().unwrap_or(start);
    let path = start
        .ancestors()
        .map(|d| d.join(".vale.ini"))
        .find(|p| p.is_file())?;
    let text = std::fs::read_to_string(&path).ok()?;
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut styles_path = dir.join("styles");
    let mut based_on_styles = Vec::new();
    let mut min_alert_level = None;
    let mut vocab = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "StylesPath" => styles_path = dir.join(value.trim()),
            "MinAlertLevel" => min_alert_level = Some(value.trim().to_lowercase()),
            "Vocab" => vocab.extend(
                value
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            ),
            "BasedOnStyles" => based_on_styles.extend(
                value
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            ),
            _ => {}
        }
    }
    based_on_styles.sort();
    based_on_styles.dedup();
    Some(ValeConfig {
        path,
        styles_path,
        based_on_styles,
        min_alert_level,
        vocab,
    })
}
