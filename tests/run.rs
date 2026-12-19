//! End-to-end tests: every program in tests/programs is compiled and run,
//! and every program in tests/errors must be rejected with the expected message.
//!
//! Expectations live in the source files as comments:
//!   // expect: <a line of stdout>
//!   // expect-panic: <text that must appear on stderr; exit code must be 101>
//!   // error: <text that must appear in the compile error>

use std::path::{Path, PathBuf};
use std::process::Command;

fn rattle() -> &'static str {
    env!("CARGO_BIN_EXE_rattle")
}

fn files(dir: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
    let mut v: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().map(|x| x == "rt").unwrap_or(false))
        .collect();
    v.sort();
    v
}

fn directives(src: &str, key: &str) -> Vec<String> {
    let tag = format!("// {}:", key);
    src.lines()
        .filter_map(|l| l.trim_start().strip_prefix(&tag))
        .map(|s| s.strip_prefix(' ').unwrap_or(s).to_string())
        .collect()
}

fn run_program(path: &Path, extra: &[&str]) -> Result<(), String> {
    let src = std::fs::read_to_string(path).unwrap();
    let expect = directives(&src, "expect");
    let panic = directives(&src, "expect-panic");
    let out = Command::new(rattle())
        .arg("run")
        .arg(path)
        .args(extra)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let got: Vec<&str> = stdout.lines().collect();
    let name = path.file_name().unwrap().to_string_lossy();
    if got != expect.iter().map(|s| s.as_str()).collect::<Vec<_>>() {
        return Err(format!(
            "{} {:?}: stdout mismatch\n--- expected\n{}\n--- got\n{}\n--- stderr\n{}",
            name,
            extra,
            expect.join("\n"),
            stdout,
            stderr
        ));
    }
    match panic.first() {
        Some(p) => {
            if out.status.code() != Some(101) || !stderr.contains(p.as_str()) {
                return Err(format!(
                    "{} {:?}: expected panic containing {:?}, got status {:?}, stderr:\n{}",
                    name,
                    extra,
                    p,
                    out.status.code(),
                    stderr
                ));
            }
        }
        None => {
            if !out.status.success() {
                return Err(format!(
                    "{} {:?}: exited with {:?}\n{}",
                    name,
                    extra,
                    out.status.code(),
                    stderr
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn programs_run_with_expected_output() {
    let mut failures = Vec::new();
    let progs = files("tests/programs");
    assert!(!progs.is_empty());
    for p in &progs {
        for mode in [&[][..], &["--debug"][..]] {
            if let Err(e) = run_program(p, mode) {
                failures.push(e);
            }
        }
    }
    if !failures.is_empty() {
        panic!(
            "{} failure(s):\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}

#[test]
fn examples_compile_and_run() {
    let mut failures = Vec::new();
    for p in files("examples") {
        let out = Command::new(rattle()).arg("run").arg(&p).output().unwrap();
        if !out.status.success() {
            failures.push(format!(
                "{}: {}",
                p.display(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn bad_programs_are_rejected() {
    let mut failures = Vec::new();
    let progs = files("tests/errors");
    assert!(!progs.is_empty());
    for p in &progs {
        let src = std::fs::read_to_string(p).unwrap();
        let want = directives(&src, "error");
        assert!(!want.is_empty(), "{} has no `// error:` line", p.display());
        let out = Command::new(rattle()).arg("check").arg(p).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.code() != Some(1) || !want.iter().all(|w| stderr.contains(w.as_str())) {
            failures.push(format!(
                "{}: expected error {:?}, got status {:?}:\n{}",
                p.display(),
                want,
                out.status.code(),
                stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
