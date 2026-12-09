//! Guard for the `#[ignore]` tests: every one in `crates/` has one row in
//! `docs/product/ignored-tests.md`, which names its reason and the job or
//! command that runs it. A new `#[ignore]` without a row fails this test.

use std::path::{Path, PathBuf};

const PAGE: &str = "docs/product/ignored-tests.md";
const MARKER: &str = concat!("#[ig", "nore");

/// Collect every `*.rs` file under `dir`, skipping `target` directories.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|error| panic!("read {}: {error}", dir.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The function name of each `#[ignore]` test in `source`.
fn ignored_tests(source: &str) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut names = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with(MARKER) {
            continue;
        }
        let Some(fn_line) = lines[index + 1..].iter().find(|next| {
            let text = next.trim_start();
            text.starts_with("fn ") || text.starts_with("pub fn ") || text.starts_with("async fn ")
        }) else {
            continue;
        };
        let after_fn = fn_line.trim_start().split("fn ").nth(1).unwrap_or("");
        let name = after_fn.split('(').next().unwrap_or("").trim();
        names.push(name.to_string());
    }
    names
}

/// `"<path> <name>"` for each ignored test with no table row in `page`.
/// A row holds the path and the name, each wrapped in backticks.
fn missing_rows(files: &[(String, String)], page: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for (path, source) in files {
        for name in ignored_tests(source) {
            let path_cell = format!("`{path}`");
            let name_cell = format!("`{name}`");
            let has_row = page.lines().any(|line| {
                line.starts_with('|') && line.contains(&path_cell) && line.contains(&name_cell)
            });
            if !has_row {
                missing.push(format!("{path} {name}"));
            }
        }
    }
    missing
}

#[test]
fn every_ignored_test_has_a_row() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut paths = Vec::new();
    rust_files(&root.join("crates"), &mut paths);
    let mut files = Vec::new();
    for path in paths {
        let relative = path
            .strip_prefix(&root)
            .expect("source file under the repository root")
            .to_string_lossy()
            .replace('\\', "/");
        let source = std::fs::read_to_string(&path).expect("read source file");
        files.push((relative, source));
    }
    let page = std::fs::read_to_string(root.join(PAGE))
        .unwrap_or_else(|error| panic!("read {PAGE}: {error}"));
    let found: usize = files
        .iter()
        .map(|(_, source)| ignored_tests(source).len())
        .sum();
    assert!(
        found >= 4,
        "found {found} ignored tests, expected at least 4"
    );
    let missing = missing_rows(&files, &page);
    assert!(
        missing.is_empty(),
        "ignored tests without a row in {PAGE}: {missing:?}"
    );
}

#[test]
fn a_new_ignore_without_a_row_is_reported() {
    let source = format!("{MARKER}]\nfn brand_new_slow_test() {{}}\n");
    let files = vec![("crates/x/tests/t.rs".to_string(), source)];
    let missing = missing_rows(&files, "| `crates/x/tests/t.rs` | `other_test` | r | j |");
    assert_eq!(
        missing,
        vec!["crates/x/tests/t.rs brand_new_slow_test".to_string()]
    );
    let with_row = missing_rows(
        &files,
        "| `crates/x/tests/t.rs` | `brand_new_slow_test` | r | j |",
    );
    assert!(with_row.is_empty(), "{with_row:?}");
}

#[test]
fn a_comment_is_not_an_ignore() {
    assert!(ignored_tests("//! the marker is `#[ignore]` in a comment\nfn f() {}\n").is_empty());
}
