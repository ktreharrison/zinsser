//! Confirms the Vale bridge batches multiple files into one `vale`
//! invocation instead of spawning one process per file (#16). Stands in a
//! tiny shell-script `vale` on PATH that logs every invocation's argv,
//! rather than trying to install a real Vale binary, so this runs without
//! network access and without Vale itself installed. Unix only: the stub
//! is a POSIX shell script, and Windows resolves `Command::new("vale")`
//! differently (see `ci-and-reviews.md` on the three-OS CI matrix).

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

fn unique_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zinsser-valebatch-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes a `vale` stand-in on its own PATH entry that appends each
/// invocation's argv to `log_path` (one line per call) and answers
/// `--version` or `--output=JSON <files...>` with valid, empty-per-file
/// JSON -- enough for `zinsser` to treat it as a real, working Vale.
fn write_vale_stub(bin_dir: &std::path::Path, log_path: &std::path::Path) {
    let script = format!(
        r#"#!/bin/sh
echo "$*" >> {log}
case "$1" in
  --version) echo "vale stub 0.0.0"; exit 0 ;;
esac
shift
printf '{{'
first=1
for f in "$@"; do
  if [ "$first" -eq 0 ]; then printf ','; fi
  printf '"%s":[]' "$f"
  first=0
done
printf '}}'
"#,
        log = log_path.display()
    );
    let path = bin_dir.join("vale");
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

#[test]
fn checking_several_files_makes_one_vale_call_not_one_per_file() {
    const FILE_COUNT: usize = 5;

    let project = unique_dir("project");
    fs::write(
        project.join(".vale.ini"),
        "StylesPath = styles\n\n[*.md]\nBasedOnStyles = Zinsser, Stub\n",
    )
    .unwrap();
    fs::create_dir_all(project.join("styles/Zinsser")).unwrap();
    for i in 0..FILE_COUNT {
        fs::write(
            project.join(format!("doc{i}.md")),
            "Plain ordinary prose.\n",
        )
        .unwrap();
    }

    let bin_dir = unique_dir("bin");
    let log_dir = unique_dir("log");
    let log_path = log_dir.join("invocations.log");
    write_vale_stub(&bin_dir, &log_path);

    let path_with_stub = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new(env!("CARGO_BIN_EXE_zinsser"))
        .args(["check", "."])
        .current_dir(&project)
        .env("PATH", path_with_stub)
        .output()
        .unwrap();
    assert!(
        matches!(out.status.code(), Some(0) | Some(1)),
        "unexpected failure running zinsser against the stub: {out:?}"
    );

    let log = fs::read_to_string(&log_path).unwrap_or_default();
    let output_calls: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("--output=JSON"))
        .collect();
    assert_eq!(
        output_calls.len(),
        1,
        "checking {FILE_COUNT} files must make exactly one batched 'vale --output=JSON' \
         call, not one call per file: {log:?}"
    );
    for i in 0..FILE_COUNT {
        assert!(
            output_calls[0].contains(&format!("doc{i}.md")),
            "the one batched call must still cover every file: {output_calls:?}"
        );
    }

    fs::remove_dir_all(&project).ok();
    fs::remove_dir_all(&bin_dir).ok();
    fs::remove_dir_all(&log_dir).ok();
}
