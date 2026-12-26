//! The built-in style engine must reproduce Vale's output on the bundled
//! rules. `tests/style_corpus/vale_baseline.json` was captured from Vale 3.27
//! with this command (run from the repo root):
//!
//!   vale --config .vale.ini --output=JSON <file>
//!
//! for every file listed in `CORPUS`. Regenerate it whenever a rule changes,
//! and check the diff: it is the contract for Vale compatibility.

use std::collections::BTreeSet;
use zinsser::style_pass::StylePass;

const CORPUS: [&str; 5] = [
    "tests/style_corpus/mixed.md",
    "fixtures/bad_corporate.md",
    "fixtures/clean_craft.md",
    "fixtures/craft.md",
    "fixtures/slop.md",
];

type Alert = (String, usize, usize, String, String, String, String);

fn baseline() -> BTreeSet<Alert> {
    let raw = std::fs::read_to_string("tests/style_corpus/vale_baseline.json").unwrap();
    let items: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
    items
        .iter()
        .map(|a| {
            (
                a["file"].as_str().unwrap().to_string(),
                a["line"].as_u64().unwrap() as usize,
                a["column"].as_u64().unwrap() as usize,
                a["check"].as_str().unwrap().to_string(),
                a["match"].as_str().unwrap().to_string(),
                a["severity"].as_str().unwrap().to_string(),
                a["message"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn severity_name(s: &zinsser::types::Severity) -> String {
    format!("{s:?}").to_lowercase()
}

fn builtin() -> BTreeSet<Alert> {
    let pass = StylePass::bundled();
    let mut out = BTreeSet::new();
    for file in CORPUS {
        let content = std::fs::read_to_string(file).unwrap();
        for d in pass.check(&content, file) {
            // Recover the matched text from the source position for comparison.
            let line = content.lines().nth(d.line - 1).unwrap_or("");
            let start: String = line.chars().skip(d.column - 1).collect();
            out.insert((
                d.file.clone(),
                d.line,
                d.column,
                d.rule_id.clone(),
                start,
                severity_name(&d.severity),
                d.message.clone(),
            ));
        }
    }
    out
}

#[test]
fn builtin_engine_matches_pinned_vale_output() {
    let expected = baseline();
    let actual = builtin();
    // Compare on everything except the match text, which the built-in side
    // only knows as "the rest of the line from the column"; check that the
    // Vale match is a prefix of it.
    let key = |a: &Alert| (a.0.clone(), a.1, a.2, a.3.clone(), a.5.clone(), a.6.clone());
    let exp_keys: BTreeSet<_> = expected.iter().map(key).collect();
    let act_keys: BTreeSet<_> = actual.iter().map(key).collect();
    let missing: Vec<_> = exp_keys.difference(&act_keys).collect();
    let extra: Vec<_> = act_keys.difference(&exp_keys).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "built-in engine differs from Vale.\nmissing ({}):\n{:#?}\nextra ({}):\n{:#?}",
        missing.len(),
        missing,
        extra.len(),
        extra
    );
    for e in &expected {
        let a = actual.iter().find(|a| key(a) == key(e)).unwrap();
        assert!(
            a.4.starts_with(&e.4) || a.4.to_lowercase().starts_with(&e.4.to_lowercase()),
            "{}:{}:{} {}: source at column does not start with Vale match {:?}: {:?}",
            e.0,
            e.1,
            e.2,
            e.3,
            e.4,
            a.4
        );
    }
}

fn temp_project(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("zinsser-style-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("styles/Zinsser")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    root
}

#[test]
fn vale_config_is_found_upward_and_names_external_styles() {
    let root = temp_project("config");
    std::fs::write(
        root.join(".vale.ini"),
        "StylesPath = styles\n\n[*.md]\nBasedOnStyles = Zinsser, Team ,Microsoft\n",
    )
    .unwrap();
    let config = zinsser::style_pass::vale_config(&root.join("docs")).unwrap();
    assert_eq!(
        config.styles_path,
        root.canonicalize().unwrap().join("styles")
    );
    assert_eq!(config.external_styles(), ["Microsoft", "Team"]);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn project_rule_files_replace_the_bundled_ones() {
    let root = temp_project("override");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/Words.yml"),
        "extends: existence\nmessage: \"Avoid '%s'.\"\nlevel: error\nignorecase: true\ntokens:\n  - widget\n",
    )
    .unwrap();
    // A rule type the engine does not run is skipped, not an error.
    std::fs::write(
        root.join("styles/Zinsser/Seq.yml"),
        "extends: sequence\nmessage: x\ntokens:\n  - tag: NN\n",
    )
    .unwrap();
    let pass = StylePass::for_project(&root.join("docs")).unwrap();
    assert_eq!(pass.rule_names(), ["Zinsser.Words"]);
    let diags = pass.check("The Widget works.\n", "a.md");
    assert_eq!(diags.len(), 1);
    assert_eq!((diags[0].line, diags[0].column), (1, 5));
    assert_eq!(diags[0].message, "Avoid 'Widget'.");
    std::fs::remove_dir_all(root).unwrap();
}

/// A broken rule file is reported, not fatal: the rest of the project's
/// rules, and every other pass, still run (round-5 bug-bash #9, #19).
#[test]
fn invalid_project_rule_is_reported_but_does_not_block_the_rest() {
    let root = temp_project("invalid");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/Bad.yml"),
        "extends: existence\nmessage: x\ntokens:\n  - '(unclosed'\n",
    )
    .unwrap();
    std::fs::write(
        root.join("styles/Zinsser/Good.yml"),
        "extends: existence\nmessage: \"Avoid '%s'.\"\nlevel: error\nignorecase: true\ntokens:\n  - widget\n",
    )
    .unwrap();
    let pass =
        StylePass::for_project_partial(&root).expect("a broken rule file must not abort the rest");
    assert_eq!(pass.rule_names(), ["Zinsser.Good"]);
    assert_eq!(pass.broken_rules.len(), 1, "{:?}", pass.broken_rules);
    assert_eq!(pass.broken_rules[0].0, "Bad");
    assert!(
        pass.broken_rules[0].1.contains("Bad.yml"),
        "{:?}",
        pass.broken_rules[0]
    );
    let diags = pass.check("The Widget works.\n", "a.md");
    assert_eq!(diags.len(), 1, "the valid sibling rule must still run");

    // The strict `for_project` is the pre-round-5 library-API compat path:
    // a library caller that only checks `.is_err()` still sees a failure,
    // instead of silently getting `Ok` with a partial rule set (Sourcery
    // review of PR #23).
    let error = StylePass::for_project(&root)
        .err()
        .expect("the strict entry point must still error on a broken rule");
    assert!(format!("{error}").contains("Bad.yml"), "{error}");

    std::fs::remove_dir_all(root).unwrap();
}

/// Several broken rule files at once are all reported, not just whichever
/// sorts first alphabetically (round-5 bug-bash #19).
#[test]
fn multiple_invalid_project_rules_are_all_reported() {
    let root = temp_project("multi-invalid");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/AAA_BadSyntax.yml"),
        "this: [is, not, valid: yaml structure }}}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("styles/Zinsser/BBB_MissingExtends.yml"),
        "message: x\nlevel: warning\ntokens:\n  - foo\n",
    )
    .unwrap();
    std::fs::write(
        root.join("styles/Zinsser/CCC_BadRegex.yml"),
        "extends: existence\nmessage: x\ntokens:\n  - 'unbalanced(paren'\n",
    )
    .unwrap();
    let pass =
        StylePass::for_project_partial(&root).expect("broken rule files must not abort the run");
    let mut broken: Vec<&str> = pass.broken_rules.iter().map(|(r, _)| r.as_str()).collect();
    broken.sort();
    assert_eq!(
        broken,
        ["AAA_BadSyntax", "BBB_MissingExtends", "CCC_BadRegex"]
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// A native-rule-named file that cannot even be read (unlike one that
/// parses but is wrong) is still reported, not silently skipped (Sourcery
/// review of PR #23).
#[test]
fn unreadable_native_rule_file_is_reported() {
    let root = temp_project("native-unreadable");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    // A directory where zinsser expects a file: read_to_string errors.
    std::fs::create_dir_all(root.join("styles/Zinsser/CadenceMonotony.yml")).unwrap();
    let pass = StylePass::for_project_partial(&root)
        .expect("an unreadable native rule file must not abort the run");
    assert_eq!(pass.broken_rules.len(), 1, "{:?}", pass.broken_rules);
    assert_eq!(pass.broken_rules[0].0, "CadenceMonotony");
    std::fs::remove_dir_all(root).unwrap();
}

/// When Vale is installed, compare against it live, so the pinned baseline
/// cannot drift from the rule files unnoticed.
#[test]
fn builtin_engine_matches_live_vale_when_installed() {
    if std::process::Command::new("vale")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("vale not installed; skipping live comparison");
        return;
    }
    let mut live = BTreeSet::new();
    for file in CORPUS {
        let out = std::process::Command::new("vale")
            .args(["--config", ".vale.ini", "--output=JSON", file])
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        for (_, alerts) in json.as_object().into_iter().flatten() {
            for a in alerts.as_array().into_iter().flatten() {
                live.insert((
                    file.to_string(),
                    a["Line"].as_u64().unwrap() as usize,
                    a["Span"][0].as_u64().unwrap() as usize,
                    a["Check"].as_str().unwrap().to_string(),
                    a["Message"].as_str().unwrap().to_string(),
                ));
            }
        }
    }
    let ours: BTreeSet<_> = builtin()
        .into_iter()
        .map(|a| (a.0, a.1, a.2, a.3, a.6))
        .collect();
    assert_eq!(ours, live, "built-in engine and live Vale disagree");
}

/// A zero-width character, or a combining mark with no real composed form
/// (so it cannot be a genuine accent), next to a flagged word must not
/// defeat detection (round-5 bug-bash #17). U+0334 COMBINING TILDE OVERLAY
/// never composes with a plain Latin letter (verified: `e`, `l`, `v`, `a`,
/// `g` all stay two codepoints under NFC), so it stands in for "mark with
/// no legitimate reading" throughout.
#[test]
fn invisible_unicode_characters_do_not_defeat_matching() {
    let pass = StylePass::bundled();
    let cases = [
        ("we must leverage this quarter.", "control"),
        (
            "we must \u{0334}leverage this quarter.",
            "non-composing mark before",
        ),
        (
            "we must leverage\u{0334} this quarter.",
            "non-composing mark after",
        ),
        ("we must \u{200b}leverage this quarter.", "zero-width before"),
        ("we must leverage\u{200b} this quarter.", "zero-width after"),
        ("we must lever\u{200b}age this quarter.", "zero-width inside"),
        // U+200E/U+200F (bidi marks) and U+00AD (soft hyphen) are Format,
        // not Mark, and were reported as still missed before this fix.
        ("we must \u{200e}leverage this quarter.", "LRM before"),
        ("we must leverage\u{200f} this quarter.", "RLM after"),
        ("we must lever\u{00ad}age this quarter.", "soft hyphen inside"),
        (
            "we must l\u{0334}e\u{0334}v\u{0334}e\u{0334}r\u{0334}a\u{0334}g\u{0334}e\u{0334} this quarter.",
            "a non-composing mark on every letter",
        ),
    ];
    for (text, label) in cases {
        let diags = pass.check(text, "a.md");
        assert!(
            diags.iter().any(|d| d.rule_id == "Zinsser.Clutter"),
            "{label}: expected Zinsser.Clutter on {text:?}, got {diags:?}"
        );
    }
}

/// Sourcery review of PR #23: stripping every combining mark unconditionally
/// also stripped a legitimate decomposed accent (a base letter followed by
/// its own combining mark, with a real composed form, e.g. `e` + U+0301 ->
/// `é`), turning an accented word into a plain-ASCII one and letting it
/// collide with an unrelated token. Demonstrated concretely: a custom rule
/// flagging "resume" must not fire on decomposed "résumé" (r-e+U+0301-s-u-
/// m-e+U+0301), which naive unconditional mark-stripping would turn into
/// the literal substring "resume".
#[test]
fn legitimate_accents_are_not_mistaken_for_evasion() {
    let root = temp_project("accent-regression");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/Probe.yml"),
        "extends: existence\nmessage: \"hit: '%s'\"\nlevel: error\nignorecase: true\ntokens:\n  - resume\n",
    )
    .unwrap();
    let pass = StylePass::for_project(&root).unwrap();
    let decomposed_resume = "re\u{0301}sume\u{0301}"; // "résumé", decomposed
    let text = format!("Attach your {decomposed_resume} to the email.\n");
    let diags = pass.check(&text, "a.md");
    assert!(
        diags.is_empty(),
        "decomposed résumé must not match the literal token \"resume\": {diags:?}"
    );
    // The identical rule still fires on the real, unaccented word.
    let diags = pass.check("Please resume the task.\n", "a.md");
    assert_eq!(diags.len(), 1, "{diags:?}");
    std::fs::remove_dir_all(root).unwrap();
}

/// `score` on a project with a broken custom rule must fail, not quietly
/// print an incomplete grade (Sourcery review of PR #23).
#[test]
fn score_fails_when_a_custom_rule_is_broken() {
    let root = temp_project("score-broken-rule");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/Bad.yml"),
        "extends: existence\nmessage: x\ntokens:\n  - '(unclosed'\n",
    )
    .unwrap();
    std::fs::write(root.join("doc.md"), "Some perfectly ordinary prose.\n").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_zinsser"))
        .args(["score", "doc.md"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "score must fail when a custom rule could not be loaded"
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("Overall Grade"),
        "the (incomplete) scorecard should still print"
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// A custom rule explicitly written to target an invisible character (a
/// project auditing for zero-width-space abuse, say) must still be able to
/// match it: it would otherwise always see the stripped copy and could
/// never fire (Sourcery review of PR #23).
#[test]
fn custom_rule_can_still_target_an_invisible_character() {
    let root = temp_project("targets-invisible");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/ZeroWidth.yml"),
        "extends: existence\nmessage: \"zero-width space found\"\nlevel: error\nnonword: true\ntokens:\n  - \"\u{200b}\"\n",
    )
    .unwrap();
    let pass = StylePass::for_project(&root).unwrap();
    let diags = pass.check("there is a hidden\u{200b}space here.\n", "a.md");
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].message, "zero-width space found");
    std::fs::remove_dir_all(root).unwrap();
}

/// Several separated invisible characters in one block must each map back
/// to their own correct position (exercises more than one breakpoint in
/// the sparse offset map, not just the single-strip case).
#[test]
fn multiple_separated_invisible_characters_map_back_correctly() {
    let pass = StylePass::bundled();
    let text = "We must \u{200b}leverage this and also \u{200b}utilize that today.";
    let diags = pass.check(text, "a.md");
    let mut hits: Vec<(usize, &str)> = diags
        .iter()
        .filter(|d| d.rule_id == "Zinsser.Clutter")
        .map(|d| (d.column, d.message.as_str()))
        .collect();
    hits.sort();
    assert_eq!(hits.len(), 2, "{diags:?}");
    for (column, _) in &hits {
        let real_char: String = text.chars().skip(*column - 1).take(1).collect();
        assert!(
            real_char == "l" || real_char == "u",
            "column {column} does not point at the real word start in {text:?}"
        );
    }
}

/// The position reported for a match that needed stripping still lands on a
/// real character of the original (unstripped) block text.
#[test]
fn invisible_unicode_match_position_stays_in_bounds() {
    let pass = StylePass::bundled();
    let text = "We must lever\u{200b}age our core work.";
    let diags = pass.check(text, "a.md");
    let hit = diags
        .iter()
        .find(|d| d.rule_id == "Zinsser.Clutter")
        .expect("leverage must still be flagged");
    // Column is 1-based and character-counted; must point inside the line,
    // not past its end (which would mean the offset map was wrong).
    assert!(hit.column >= 1 && hit.column <= text.chars().count());
}

/// A project file named after a natively-implemented rule (see
/// `NATIVE_RULES`) is silently dropped either way, but is only reported when
/// its content was actually changed from the bundled default: a project
/// that never touched the `zinsser init`-installed file stays quiet (round-5
/// bug-bash #18).
#[test]
fn customized_native_rule_file_is_reported_as_skipped() {
    let root = temp_project("native-rule");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    std::fs::write(
        root.join("styles/Zinsser/CadenceMonotony.yml"),
        "extends: existence\nlevel: error\nignorecase: true\nmessage: \"custom override fired: '%s'\"\ntokens:\n  - zzz_custom_cadence_override_canary_zzz\n",
    )
    .unwrap();
    let pass = StylePass::for_project(&root).unwrap();
    assert_eq!(pass.natively_skipped, ["Zinsser.CadenceMonotony"]);
    // And the custom content really is never used, matching the project's
    // own bundled behavior: no rule named Zinsser.CadenceMonotony exists.
    assert!(!pass.rule_names().contains(&"Zinsser.CadenceMonotony"));
    let diags = pass.check(
        "Canary line: zzz_custom_cadence_override_canary_zzz should not fire.\n",
        "a.md",
    );
    assert!(diags.is_empty(), "{diags:?}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn untouched_native_rule_file_is_not_reported() {
    let root = temp_project("native-rule-untouched");
    std::fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    // The exact bytes `zinsser init` would have installed.
    std::fs::write(
        root.join("styles/Zinsser/CadenceMonotony.yml"),
        include_str!("../styles/Zinsser/CadenceMonotony.yml"),
    )
    .unwrap();
    let pass = StylePass::for_project(&root).unwrap();
    assert!(
        pass.natively_skipped.is_empty(),
        "{:?}",
        pass.natively_skipped
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// `StyleRule::parse` must error on a wrong-typed field instead of silently
/// coercing it to a default (round-5 bug-bash #20).
#[test]
fn wrong_typed_fields_are_rejected_not_silently_coerced() {
    use zinsser::style_pass::StyleRule;

    let cases: &[(&str, &str, &str)] = &[
        (
            "extends as a list reports a type error, not a misleading `missing extends`",
            "extends: [existence]\nlevel: warning\nmessage: x\ntokens: [a]\n",
            "must be a string",
        ),
        (
            "ignorecase as a quoted string is rejected",
            "extends: existence\nignorecase: \"true\"\nmessage: x\ntokens: [a]\n",
            "ignorecase",
        ),
        (
            "a non-string tokens entry is rejected",
            "extends: existence\nmessage: x\ntokens:\n  - a\n  - nested: mistake\n",
            "tokens",
        ),
        (
            "a non-string/integer swap value is rejected",
            "extends: substitution\nmessage: x\nswap:\n  weirdword: null\n",
            "swap",
        ),
        (
            "a wrong-typed scope is rejected, not silently unrestricted",
            "extends: existence\nmessage: x\nscope: 42\ntokens: [a]\n",
            "scope",
        ),
    ];
    for (label, yaml, expect_substring) in cases {
        let error = StyleRule::parse("Zinsser", "Probe", yaml)
            .err()
            .unwrap_or_else(|| panic!("{label}: expected an error, got Ok"));
        let text = format!("{error:#}");
        assert!(
            text.to_lowercase()
                .contains(&expect_substring.to_lowercase()),
            "{label}: error {text:?} does not mention {expect_substring:?}"
        );
    }
}

/// The identical rule with a real boolean, instead of a quoted string,
/// still parses and still keeps the name the author gave it (the type error
/// case above is new; the correctly-typed case must be unaffected).
#[test]
fn correctly_typed_ignorecase_is_unaffected() {
    use zinsser::style_pass::{ParseOutcome, StyleRule};
    let yaml =
        "extends: existence\nignorecase: true\nmessage: \"hit: '%s'\"\ntokens: [SpecialJargon]\n";
    let ParseOutcome::Rule(rule) = StyleRule::parse("Zinsser", "Probe", yaml).unwrap() else {
        panic!("expected a Rule outcome");
    };
    assert_eq!(rule.name, "Zinsser.Probe");
}

/// Copy `tests/style_corpus/project` to a temp dir with the given
/// MinAlertLevel, so tests can vary the config without touching the repo.
fn feature_project(level: &str) -> std::path::PathBuf {
    let src = std::path::Path::new("tests/style_corpus/project");
    let dst = std::env::temp_dir().join(format!("zinsser-feat-{level}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    std::fs::create_dir_all(dst.join("styles/Zinsser")).unwrap();
    for entry in std::fs::read_dir(src.join("styles/Zinsser")).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(
            &path,
            dst.join("styles/Zinsser").join(path.file_name().unwrap()),
        )
        .unwrap();
    }
    std::fs::copy(src.join("doc.md"), dst.join("doc.md")).unwrap();
    let ini = std::fs::read_to_string(src.join(".vale.ini"))
        .unwrap()
        .replace(
            "MinAlertLevel = suggestion",
            &format!("MinAlertLevel = {level}"),
        );
    std::fs::write(dst.join(".vale.ini"), ini).unwrap();
    dst
}

fn feature_baseline(level: &str) -> BTreeSet<(usize, usize, String, String)> {
    let raw = std::fs::read_to_string("tests/style_corpus/project/vale_baseline.json").unwrap();
    let items: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
    items
        .iter()
        .filter(|a| a["level"] == level)
        .map(|a| {
            (
                a["line"].as_u64().unwrap() as usize,
                a["column"].as_u64().unwrap() as usize,
                a["check"].as_str().unwrap().to_string(),
                a["message"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// nonword, raw (with and without tokens), substitution nonword and
/// MinAlertLevel match Vale; scoped and non-text rule types are handed off.
#[test]
fn engine_matches_vale_on_rule_features_and_hands_off_the_rest() {
    for level in ["suggestion", "warning"] {
        let dir = feature_project(level);
        let pass = StylePass::for_project(&dir).unwrap();
        let handed: Vec<&str> = pass.needs_vale.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(handed, ["Zinsser.Caps", "Zinsser.HeadingWord"]);
        let content = std::fs::read_to_string(dir.join("doc.md")).unwrap();
        let ours: BTreeSet<_> = pass
            .check(&content, "doc.md")
            .into_iter()
            .map(|d| (d.line, d.column, d.rule_id, d.message))
            .collect();
        let expected: BTreeSet<_> = feature_baseline(level)
            .into_iter()
            .filter(|a| !handed.contains(&a.2.as_str()))
            .collect();
        assert_eq!(ours, expected, "MinAlertLevel = {level}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// End to end: with Vale installed, `zinsser check` reports exactly what Vale
/// does for the style rules, the handed-off ones included, without duplicates.
#[test]
fn check_matches_vale_end_to_end_when_installed() {
    if std::process::Command::new("vale")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("vale not installed; skipping end-to-end comparison");
        return;
    }
    for level in ["suggestion", "warning"] {
        let dir = feature_project(level);
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_zinsser"))
            .args(["check", "doc.md", "--no-harper", "--format", "json"])
            .current_dir(&dir)
            .output()
            .unwrap();
        let diags: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
        let ours: BTreeSet<_> = diags
            .iter()
            .filter(|d| {
                let id = d["rule_id"].as_str().unwrap();
                id.starts_with("Zinsser.") && !id.starts_with("Zinsser.Cadence")
            })
            .map(|d| {
                (
                    d["line"].as_u64().unwrap() as usize,
                    d["column"].as_u64().unwrap() as usize,
                    d["rule_id"].as_str().unwrap().to_string(),
                    d["message"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            ours.len(),
            diags
                .iter()
                .filter(|d| {
                    let id = d["rule_id"].as_str().unwrap();
                    id.starts_with("Zinsser.") && !id.starts_with("Zinsser.Cadence")
                })
                .count(),
            "duplicate alerts"
        );
        assert_eq!(ours, feature_baseline(level), "MinAlertLevel = {level}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
