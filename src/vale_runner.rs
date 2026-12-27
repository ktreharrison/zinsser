use crate::types::{Diagnostic, Severity};
use anyhow::Result;
use colored::Colorize;
use serde_json::Value;
use std::process::Command;
use std::sync::Once;

static VALE_MISSING_NOTICE: Once = Once::new();

pub struct ValeRunner;

/// Files per `vale` invocation. Chunked rather than one process for the
/// whole file list, so a very large tree does not build a single command
/// line past the OS argument-length limit; still cuts the per-file
/// subprocess cost (#16) to at most this many processes instead of one per
/// file.
const MAX_FILES_PER_INVOCATION: usize = 200;

/// Zinsser's own checks run built in (see `style_pass`), so Vale's copies are
/// dropped to avoid reporting them twice, except the rules the built-in
/// engine handed to Vale (`needs_vale`).
fn is_builtin_check(rule_id: &str, needs_vale: &[String]) -> bool {
    rule_id
        .split_once('.')
        .is_some_and(|(style, _)| style.eq_ignore_ascii_case(crate::style_pass::STYLE))
        && !needs_vale.iter().any(|r| r.eq_ignore_ascii_case(rule_id))
}

/// Pulls the diagnostics out of one Vale `--output=JSON` response
/// (`{"<file>": [<message>, ...], ...}`), attributing each message to the
/// file key it actually came back under. Vale returns this same shape
/// whether one file or many were passed on the command line, which is what
/// batching the invocation (see `ValeRunner::run`) relies on.
fn diagnostics_from_json(v: &Value, needs_vale: &[String]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if let Some(files_map) = v.as_object() {
        for (file_path, messages) in files_map {
            if let Some(messages) = messages.as_array() {
                for msg in messages {
                    if let Some(m) = msg.as_object() {
                        let rule_id = m.get("Check").and_then(|v| v.as_str()).unwrap_or("");
                        if is_builtin_check(rule_id, needs_vale) {
                            continue;
                        }
                        diagnostics.push(ValeRunner::parse_msg(m, file_path));
                    }
                }
            }
        }
    }
    diagnostics
}

impl ValeRunner {
    /// Whether a `vale` binary can be started.
    pub fn available() -> bool {
        Command::new("vale").arg("--version").output().is_ok()
    }

    /// Run Vale over every file in `file_paths`, keeping alerts from other
    /// styles and from the Zinsser rules listed in `needs_vale`. Batches
    /// into as few `vale` processes as `MAX_FILES_PER_INVOCATION` allows
    /// instead of spawning one process per file (#16): Vale's own CLI takes
    /// any number of files in one invocation, the same way `vale <dir>` is
    /// its own documented usage.
    pub fn run(file_paths: &[String], needs_vale: &[String]) -> Result<Vec<Diagnostic>> {
        let mut diagnostics = Vec::new();
        for chunk in file_paths.chunks(MAX_FILES_PER_INVOCATION) {
            diagnostics.extend(Self::run_batch(chunk, needs_vale)?);
        }
        Ok(diagnostics)
    }

    fn run_batch(file_paths: &[String], needs_vale: &[String]) -> Result<Vec<Diagnostic>> {
        if file_paths.is_empty() {
            return Ok(Vec::new());
        }
        let output = match Command::new("vale")
            .arg("--output=JSON")
            .args(file_paths)
            .output()
        {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                VALE_MISSING_NOTICE.call_once(|| {
                    eprintln!(
                        "{}",
                        "Note: 'vale' binary not found in PATH; skipping Vale style pass.".yellow()
                    );
                });
                return Ok(Vec::new());
            }
            Err(error) => return Err(error.into()),
        };

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if !output.status.success() {
            // Vale exit code 1 means issues found. Exit code 2 means a real error.
            if output.status.code() == Some(2) {
                return Err(anyhow::anyhow!("Vale Error: {}", stderr));
            }

            if stdout.trim().is_empty() {
                return Err(anyhow::anyhow!("Vale failed to produce output: {}", stderr));
            }
        }

        if stdout.trim().is_empty() {
            return Ok(Vec::new());
        }

        let v: Value = serde_json::from_str(&stdout)?;
        Ok(diagnostics_from_json(&v, needs_vale))
    }

    fn parse_msg(m: &serde_json::Map<String, Value>, file_path: &str) -> Diagnostic {
        let rule_id = m.get("Check").and_then(|v| v.as_str()).unwrap_or("Unknown");
        let message = m.get("Message").and_then(|v| v.as_str()).unwrap_or("");
        let line = m.get("Line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let span = m.get("Span").and_then(|v| v.as_array());
        let col = span
            .and_then(|s| s.first().and_then(|v| v.as_u64()))
            .unwrap_or(0) as usize;

        let severity = match m.get("Severity").and_then(|v| v.as_str()) {
            Some("error") => Severity::Error,
            Some("suggestion") => Severity::Suggestion,
            _ => Severity::Warning,
        };

        Diagnostic {
            file: file_path.to_string(),
            line,
            column: col,
            severity,
            rule_id: rule_id.to_string(),
            message: message.to_string(),
            suggested_fix: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::diagnostics_from_json;
    use serde_json::Value;

    /// The behavior batching depends on: one Vale JSON response covering
    /// several files must attribute each message to its own file, not to
    /// whichever single path the old one-file-per-call code happened to be
    /// called with (#16).
    #[test]
    fn multi_file_response_attributes_each_message_to_its_own_file() {
        let json: Value = serde_json::from_str(
            r#"{
                "a.md": [{"Check": "Vale.Other", "Message": "issue in a", "Line": 1, "Span": [1, 2], "Severity": "warning"}],
                "b.md": [{"Check": "Vale.Other", "Message": "issue in b", "Line": 2, "Span": [3, 4], "Severity": "error"}],
                "c.md": []
            }"#,
        )
        .unwrap();
        let mut diags = diagnostics_from_json(&json, &[]);
        diags.sort_by(|a, b| a.file.cmp(&b.file));
        assert_eq!(diags.len(), 2, "{diags:?}");
        assert_eq!(diags[0].file, "a.md");
        assert_eq!(diags[0].message, "issue in a");
        assert_eq!(diags[1].file, "b.md");
        assert_eq!(diags[1].message, "issue in b");
    }

    /// A rule the built-in engine already ran is still dropped per file in a
    /// batched, multi-file response, the same as it was for a single file.
    #[test]
    fn builtin_checks_are_dropped_per_file_in_a_batched_response() {
        let json: Value = serde_json::from_str(&format!(
            r#"{{
                "a.md": [{{"Check": "{style}.Clutter", "Message": "dup", "Line": 1, "Span": [1, 2], "Severity": "warning"}}],
                "b.md": [{{"Check": "Other.Rule", "Message": "keep", "Line": 1, "Span": [1, 2], "Severity": "warning"}}]
            }}"#,
            style = crate::style_pass::STYLE
        ))
        .unwrap();
        let diags = diagnostics_from_json(&json, &[]);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].file, "b.md");
    }
}
