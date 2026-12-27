//! Exit-code contract for `check` and `score` (#9): a real lint finding
//! (a warning or error) exits 1, matching the README's documented contract.
//! A tool/config failure -- a broken custom rule file, bad UTF-8 input, a
//! missing `--dictionary` file -- exits 2 instead, so a caller can tell the
//! two apart, and a broken rule file still prints its own error rather than
//! going silent.

use std::fs;
use std::process::Command;

fn temp_project(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("zinsser-exitcode-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("styles/Zinsser")).unwrap();
    root
}

fn zinsser() -> Command {
    Command::new(env!("CARGO_BIN_EXE_zinsser"))
}

#[test]
fn clean_file_exits_zero() {
    let root = temp_project("clean");
    fs::write(root.join("a.md"), "This is a short, ordinary sentence.\n").unwrap();
    let out = zinsser()
        .args(["check", "a.md", "--no-vale"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn real_lint_findings_still_exit_one_not_two() {
    let out = zinsser()
        .args(["check", "fixtures/bad_corporate.md", "--no-vale"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "lint findings alone must keep exit code 1: {out:?}"
    );
}

#[test]
fn missing_explicit_dictionary_file_exits_two_not_one() {
    let root = temp_project("missing-dict");
    fs::write(root.join("a.md"), "Some ordinary prose here.\n").unwrap();
    let out = zinsser()
        .args([
            "check",
            "a.md",
            "--no-vale",
            "--dictionary",
            "does-not-exist.txt",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a missing --dictionary file is a tool/config failure, not a lint finding: {out:?}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Dictionary file not found"),
        "stderr: {stderr}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn invalid_utf8_input_exits_two_not_one() {
    let root = temp_project("bad-utf8");
    fs::write(
        root.join("a.md"),
        b"Prose before.\n\xff\xfe\x80\x80 more text after.\n",
    )
    .unwrap();
    let out = zinsser()
        .args(["check", "a.md", "--no-vale"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "invalid UTF-8 is a tool failure, not a lint finding: {out:?}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("UTF-8"), "stderr: {stderr}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn broken_custom_rule_file_exits_two_and_still_reports_itself() {
    let root = temp_project("broken-rule");
    fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    fs::write(
        root.join("styles/Zinsser/Bad.yml"),
        "this: [is, not, valid: yaml structure }}}\n",
    )
    .unwrap();
    fs::write(root.join("a.md"), "Some perfectly ordinary prose.\n").unwrap();
    let out = zinsser()
        .args(["check", "a.md"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a broken custom rule file is a tool/config failure: {out:?}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Zinsser.Bad") && stderr.contains("could not be loaded"),
        "a broken rule file must still produce a real diagnostic, not silent zero output: {stderr}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn broken_rule_file_takes_priority_over_a_real_finding_in_the_same_run() {
    // The checked file also has its own real finding (Cadence.DelayedVerb,
    // which runs independently of the project's styles/Zinsser override) on
    // top of the broken rule file, so this proves exit 2 wins over exit 1
    // when both are true in the same run, rather than the two silently
    // merging back into one undifferentiated code.
    let root = temp_project("broken-rule-plus-finding");
    fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    fs::write(
        root.join("styles/Zinsser/Bad.yml"),
        "this: [is, not, valid: yaml structure }}}\n",
    )
    .unwrap();
    fs::write(
        root.join("a.md"),
        "After a long and incredibly complicated series of cross-functional \
         architecture review meetings in three different global regional \
         office locations, we found the bug.\n",
    )
    .unwrap();
    let out = zinsser()
        .args(["check", "a.md"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a tool/config failure must win over an ordinary finding in the same run: {out:?}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Cadence.DelayedVerb"),
        "the real finding must still be printed, not swallowed: {stdout}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn score_with_broken_custom_rule_exits_two_not_one() {
    let root = temp_project("score-broken-rule");
    fs::write(root.join(".vale.ini"), "StylesPath = styles\n").unwrap();
    fs::write(
        root.join("styles/Zinsser/Bad.yml"),
        "extends: existence\nmessage: x\ntokens:\n  - '(unclosed'\n",
    )
    .unwrap();
    fs::write(root.join("doc.md"), "Some perfectly ordinary prose.\n").unwrap();
    let out = zinsser()
        .args(["score", "doc.md"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a broken custom rule is a tool/config failure for score too: {out:?}"
    );
    fs::remove_dir_all(root).unwrap();
}
