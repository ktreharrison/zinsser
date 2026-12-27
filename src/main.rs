use anyhow::Result;
use clap::{Parser, Subcommand};
use harper_core::Dictionary;
use harper_core::FullDictionary;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zinsser::cadence_pass::CadencePass;
use zinsser::harper_pass::HarperPass;
use zinsser::markdown::{extract_prose_blocks, LineIndex};
use zinsser::reporter::Reporter;
use zinsser::style_pass::{vale_config, StylePass};
use zinsser::types::{Diagnostic, DocumentScore, Severity};
use zinsser::user_dictionary::load_user_dictionary;
use zinsser::vale_runner::ValeRunner;

#[derive(Parser)]
#[command(name = "zinsser", version)]
#[command(about = "Local-first prose linter and cadence engine", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check a file or recursively check a directory, skipping .git, target, and node_modules
    Check {
        /// Markdown file, or directory to check recursively.
        path: PathBuf,
        #[arg(long)]
        format: Option<String>,
        /// Skip Zinsser's style rules and any external Vale pass.
        #[arg(long, alias = "no-styles")]
        no_vale: bool,
        /// Skip grammar and spelling checks.
        #[arg(long)]
        no_harper: bool,
        /// Extra dictionary file (one word per line). `.zinsser/dictionary.txt` is always loaded when present.
        #[arg(long)]
        dictionary: Vec<PathBuf>,
    },
    /// Generate a craft scorecard for a file
    Score {
        path: PathBuf,
        /// Extra dictionary file (one word per line). `.zinsser/dictionary.txt` is always loaded when present.
        #[arg(long)]
        dictionary: Vec<PathBuf>,
    },
    /// Install missing Vale rules and initialize .vale.ini in the current directory
    Init,
}

const VALE_ASSETS: [(&str, &str); 10] = [
    (
        "styles/Zinsser/AI_Tells.yml",
        include_str!("../styles/Zinsser/AI_Tells.yml"),
    ),
    (
        "styles/Zinsser/CadenceMonotony.yml",
        include_str!("../styles/Zinsser/CadenceMonotony.yml"),
    ),
    (
        "styles/Zinsser/Clutter.yml",
        include_str!("../styles/Zinsser/Clutter.yml"),
    ),
    (
        "styles/Zinsser/Greybeard.yml",
        include_str!("../styles/Zinsser/Greybeard.yml"),
    ),
    (
        "styles/Zinsser/Hedging.yml",
        include_str!("../styles/Zinsser/Hedging.yml"),
    ),
    (
        "styles/Zinsser/Nominalizations.yml",
        include_str!("../styles/Zinsser/Nominalizations.yml"),
    ),
    (
        "styles/Zinsser/PassiveVoice.yml",
        include_str!("../styles/Zinsser/PassiveVoice.yml"),
    ),
    (
        "styles/Zinsser/Puffery.yml",
        include_str!("../styles/Zinsser/Puffery.yml"),
    ),
    (
        "styles/Zinsser/WeaselWords.yml",
        include_str!("../styles/Zinsser/WeaselWords.yml"),
    ),
    (
        "styles/config/scripts/CadenceMonotony.tengo",
        include_str!("../styles/config/scripts/CadenceMonotony.tengo"),
    ),
];

fn write_if_missing(path: &Path, contents: &str) -> Result<bool> {
    use std::io::Write;

    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_file() => {
            return Ok(false);
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::bail!("{} exists and is not a file", path.display());
        }
        Err(error) => return Err(error.into()),
    };

    if let Err(error) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error.into());
    }
    Ok(true)
}

fn collect_markdown_files(path: PathBuf) -> Result<Vec<PathBuf>> {
    if !path.is_dir() {
        return Ok(vec![path]);
    }

    let mut pending = vec![path];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let entry_path = entry.path();
            if file_type.is_dir() {
                if ![".git", "target", "node_modules"]
                    .contains(&entry.file_name().to_str().unwrap_or(""))
                {
                    pending.push(entry_path);
                }
            } else if file_type.is_file() && entry_path.extension().is_some_and(|ext| ext == "md") {
                files.push(entry_path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// `check`/`score` exit 1 when the only problem is a real lint finding
/// (a warning or error), matching the README's documented contract.
const EXIT_LINT_ISSUES: i32 = 1;
/// A broken custom rule file, a Harper or Vale pass that could not run, or
/// any other `?`-propagated setup failure (bad UTF-8, a missing
/// `--dictionary` file) is a tool/config problem, not a lint finding, so it
/// gets its own exit code instead of sharing code 1 with real findings (#9).
const EXIT_TOOL_ERROR: i32 = 2;

fn main() {
    if let Err(error) = run() {
        // Same message shape the default `Result`-returning `main` would
        // print (anyhow's `Debug` chain renders identically), but under
        // its own exit code rather than code 1.
        eprintln!("Error: {error:?}");
        std::process::exit(EXIT_TOOL_ERROR);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Check {
            path,
            format,
            no_vale,
            no_harper,
            dictionary,
        } => {
            let dictionary: Arc<dyn Dictionary> = load_user_dictionary(&dictionary, &path)?
                .unwrap_or_else(|| FullDictionary::curated());
            // Zinsser's own style rules run built in, from the project's
            // Vale-format rule files when it has them. An installed Vale runs
            // only for other styles the project's .vale.ini names.
            let styles = if no_vale {
                None
            } else {
                Some(StylePass::for_project_partial(&path)?)
            };
            // Rules only Vale can run faithfully: the built-in engine's
            // hand-offs plus any other styles named in .vale.ini.
            let needs_vale: Vec<String> = styles
                .iter()
                .flat_map(|s| s.needs_vale.iter().map(|(name, _)| name.clone()))
                .collect();
            let external_styles: Vec<String> = vale_config(&path)
                .map(|c| c.external_styles().iter().map(|s| s.to_string()).collect())
                .unwrap_or_default();
            let mut external_vale =
                !no_vale && (!needs_vale.is_empty() || !external_styles.is_empty());
            let mut pass_failed = false;
            if let Some(styles) = &styles {
                for note in &styles.unsupported_config {
                    eprintln!("Note: built-in style rules do not apply {note}.");
                }
                if !styles.natively_skipped.is_empty() {
                    eprintln!(
                        "Note: implemented natively, so the project's own rule file is not used: {}.",
                        styles.natively_skipped.join(", ")
                    );
                }
                for (rule, error) in &styles.broken_rules {
                    eprintln!(
                        "Error: Zinsser.{rule} could not be loaded and was skipped (the rest of the check still ran): {error}"
                    );
                    pass_failed = true;
                }
            }
            if external_vale && !ValeRunner::available() {
                external_vale = false;
                let mut skipped: Vec<String> = styles
                    .iter()
                    .flat_map(|s| s.needs_vale.iter().map(|(n, why)| format!("{n} ({why})")))
                    .collect();
                skipped.extend(external_styles.iter().map(|s| format!("style {s}")));
                eprintln!(
                    "Note: 'vale' is not installed, so these were not checked: {}.",
                    skipped.join(", ")
                );
            }
            let files = collect_markdown_files(path)?;
            let mut all_diagnostics = Vec::new();

            for file_path in &files {
                let content = std::fs::read_to_string(file_path)?;
                let path_str = file_path.to_string_lossy();
                // Built once per file: every diagnostic below looks up its
                // line/column through this instead of rescanning `content`
                // from byte 0 each time (see `LineIndex`).
                let line_index = LineIndex::new(&content);

                // 1. Harper Pass
                if !no_harper {
                    match HarperPass::lint_with_dictionary(&content, &path_str, dictionary.clone())
                    {
                        Ok(mut diags) => {
                            for d in &mut diags {
                                (d.line, d.column) = line_index.line_column(d.column);
                            }
                            all_diagnostics.extend(diags);
                        }
                        Err(e) => {
                            pass_failed = true;
                            eprintln!("Harper pass failed for {}: {}", path_str, e);
                        }
                    }
                }

                // 2. Cadence Pass
                let blocks = extract_prose_blocks(&content);
                let cadence = CadencePass::with_dictionary(dictionary.clone());
                for block in blocks {
                    let mut diags = cadence.check_block(&block, &path_str, &content);
                    for d in &mut diags {
                        (d.line, d.column) = line_index.line_column(block.source_offset(d.column));
                    }
                    all_diagnostics.extend(diags);
                }

                // 3. Style rules (built in).
                if let Some(styles) = &styles {
                    all_diagnostics.extend(styles.check(&content, &path_str));
                }
            }

            // 4. Other Vale styles, if any. One batched call (chunked, see
            // `ValeRunner::run`) for every file in this check, not one
            // process per file (#16).
            if external_vale {
                let vale_paths: Vec<String> = files
                    .iter()
                    .map(|f| f.to_string_lossy().into_owned())
                    .collect();
                match ValeRunner::run(&vale_paths, &needs_vale) {
                    Ok(diags) => all_diagnostics.extend(diags),
                    Err(e) => {
                        pass_failed = true;
                        eprintln!("Vale pass failed: {e}");
                    }
                }
            }

            all_diagnostics.sort_by(|a, b| {
                a.file
                    .cmp(&b.file)
                    .then(a.line.cmp(&b.line))
                    .then(a.column.cmp(&b.column))
            });

            if format.as_deref() == Some("json") {
                println!("{}", serde_json::to_string_pretty(&all_diagnostics)?);
            } else {
                Reporter::print_diagnostics(&all_diagnostics);
            }

            // A tool/config failure is reported under its own exit code, so
            // a caller can tell "the tool broke" from "the tool ran and
            // found issues" (#9), instead of both sharing code 1.
            if pass_failed {
                std::process::exit(EXIT_TOOL_ERROR);
            }
            if all_diagnostics
                .iter()
                .any(|d| matches!(d.severity, Severity::Error | Severity::Warning))
            {
                std::process::exit(EXIT_LINT_ISSUES);
            }
        }
        Commands::Score { path, dictionary } => {
            let dictionary: Arc<dyn Dictionary> = load_user_dictionary(&dictionary, &path)?
                .unwrap_or_else(|| FullDictionary::curated());
            let content = std::fs::read_to_string(&path)?;
            let path_str = path.to_string_lossy().to_string();
            let blocks = extract_prose_blocks(&content);
            let cadence = CadencePass::with_dictionary(dictionary.clone());
            let (words, sents, avg_len, stddev, abs_pct, avg_sv) = cadence.calculate_score(&blocks);

            // Factor the lint findings into the grade: prose the checker
            // itself complains about should not score an A. Zinsser's style
            // rules always count (built in, so the grade does not depend on
            // whether Vale is installed); other Vale styles do not. Spelling
            // suggestions never affect the grade - unknown project words are
            // dictionary coverage, not prose quality; other suggestions pull
            // the grade down at half weight, capped at one letter.
            let mut lint_diagnostics: Vec<Diagnostic> =
                HarperPass::lint_with_dictionary(&content, &path_str, dictionary.clone())?;
            for block in &blocks {
                lint_diagnostics.extend(cadence.check_block(block, &path_str, &content));
            }
            let styles = StylePass::for_project_partial(&path)?;
            lint_diagnostics.extend(styles.check(&content, &path_str));
            if !styles.needs_vale.is_empty() {
                let names: Vec<&str> = styles.needs_vale.iter().map(|(n, _)| n.as_str()).collect();
                eprintln!(
                    "Note: the grade leaves out rules that need Vale: {}.",
                    names.join(", ")
                );
            }
            if !styles.natively_skipped.is_empty() {
                eprintln!(
                    "Note: implemented natively, so the project's own rule file is not used: {}.",
                    styles.natively_skipped.join(", ")
                );
            }
            for (rule, error) in &styles.broken_rules {
                eprintln!(
                    "Error: Zinsser.{rule} could not be loaded and was skipped (the rest of the score still ran): {error}"
                );
            }
            let lint_warnings = lint_diagnostics
                .iter()
                .filter(|d| matches!(d.severity, Severity::Warning))
                .count();
            let lint_errors = lint_diagnostics
                .iter()
                .filter(|d| matches!(d.severity, Severity::Error))
                .count();
            let lint_suggestions = lint_diagnostics
                .iter()
                .filter(|d| matches!(d.severity, Severity::Suggestion))
                .count();

            let grade = zinsser::scoring::compute_grade_with_steps(
                avg_len,
                stddev,
                abs_pct,
                avg_sv,
                lint_warnings,
                zinsser::scoring::suggestion_penalty(&lint_diagnostics),
                lint_errors,
            );

            let score = DocumentScore {
                file: path_str,
                word_count: words,
                sentence_count: sents,
                avg_sentence_length: avg_len,
                sentence_length_stddev: stddev,
                abstract_noun_pct: abs_pct,
                avg_sv_distance: avg_sv,
                lint_warnings,
                lint_errors,
                lint_suggestions,
                grade,
            };
            Reporter::print_scorecard(&score);
            if !styles.broken_rules.is_empty() {
                // The printed grade leaves out whatever the broken rule(s)
                // would have found, so treat it the same as `check` already
                // does: a broken custom rule is a tool/config failure
                // (round-5 bug-bash Sourcery follow-up), not a quiet
                // partial result, and not an ordinary lint finding (#9).
                std::process::exit(EXIT_TOOL_ERROR);
            }
        }
        Commands::Init => {
            for (relative_path, contents) in VALE_ASSETS {
                let path = Path::new(relative_path);
                std::fs::create_dir_all(path.parent().unwrap())?;
                if write_if_missing(path, contents)? {
                    println!("Installed {}", relative_path);
                } else {
                    println!("Kept existing {}", relative_path);
                }
            }

            if write_if_missing(Path::new(".vale.ini"), "StylesPath = styles\nMinAlertLevel = suggestion\n\n[*.{md,txt}]\nBasedOnStyles = Zinsser\n")? {
                println!("Initialized .vale.ini.");
            } else {
                println!("Kept existing .vale.ini unchanged.");
            }

            std::fs::create_dir_all(".zinsser")?;
            if write_if_missing(
                Path::new(".zinsser/dictionary.txt"),
                "# Project words zinsser should not spelling-flag, one per line.\n# Plural and inflected forms need their own entries.\n",
            )? {
                println!("Initialized .zinsser/dictionary.txt.");
            } else {
                println!("Kept existing .zinsser/dictionary.txt unchanged.");
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::collect_markdown_files;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn check_recurses_into_directories_and_skips_build_trees() {
        let root = std::env::temp_dir().join(format!(
            "zinsser-files-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::create_dir_all(root.join("target/nested")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join(".git/notes.md"), "ignored").unwrap();
        fs::write(root.join("node_modules/pkg/README.md"), "ignored").unwrap();
        fs::write(root.join("top.md"), "top").unwrap();
        fs::write(root.join("nested/deep.md"), "nested").unwrap();
        fs::write(root.join("target/nested/generated.md"), "ignored").unwrap();
        fs::write(root.join("notes.txt"), "ignored").unwrap();

        let files = collect_markdown_files(root.clone()).unwrap();
        assert_eq!(
            files,
            vec![root.join("nested/deep.md"), root.join("top.md")]
        );
        fs::remove_dir_all(root).unwrap();
    }
}
