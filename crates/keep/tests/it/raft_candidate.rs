//! The release candidate binary is built with the `raft` feature, so the raft
//! acceptance can pass, and a free CI job runs every step of
//! `verify-raft.sh` against three local nodes (issue #303). These tests read
//! repository files as text; no cluster, kubectl or shellcheck is run here.

use std::path::Path;

fn read(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(&full)
        .unwrap_or_else(|error| panic!("read {}: {error}", full.display()))
}

fn line_containing<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    text.lines().find(|line| line.contains(needle))
}

const CANDIDATE_BUILD: &str = "cargo build --release --locked -p keep --bin keep";
const CI_RAFT_BUILD: &str =
    "cargo build --locked -p keep --bin keep --features raft --target x86_64-unknown-linux-musl";
const CI_HARNESS_RUN: &str =
    "scripts/tests/verify-raft-local.sh target/x86_64-unknown-linux-musl/debug/keep";
const RAFT_LINE: &str = "raft: per-shard hosts up";

#[test]
fn candidate_build_line_has_the_raft_feature() {
    let text = read(".github/workflows/keep-release-candidate.yml");
    let line = line_containing(&text, CANDIDATE_BUILD).expect("candidate build line");
    assert!(
        line.contains(" --features raft "),
        "no raft feature: {line}"
    );
}

#[test]
fn ci_builds_the_candidate_style_binary_with_raft() {
    let text = read(".github/workflows/ci.yml");
    assert!(
        text.contains(CI_RAFT_BUILD),
        "missing CI build: {CI_RAFT_BUILD}"
    );
    assert!(
        text.contains(CI_HARNESS_RUN),
        "missing harness run: {CI_HARNESS_RUN}"
    );
}

#[test]
fn candidate_and_ci_use_the_same_target_and_features() {
    let candidate = read(".github/workflows/keep-release-candidate.yml");
    let ci = read(".github/workflows/ci.yml");
    let candidate_line =
        line_containing(&candidate, CANDIDATE_BUILD).expect("candidate build line");
    let ci_line =
        line_containing(&ci, "cargo build --locked -p keep --bin keep").expect("CI build line");
    for line in [candidate_line, ci_line] {
        assert!(line.contains("-p keep --bin keep"), "{line}");
        assert!(line.contains("--features raft"), "{line}");
    }
    assert!(
        candidate.contains("target: x86_64-unknown-linux-musl"),
        "candidate matrix lacks the musl target CI builds"
    );
    assert!(
        ci_line.contains("--target x86_64-unknown-linux-musl"),
        "{ci_line}"
    );
}

#[test]
fn gate_needs_the_raft_candidate_job() {
    let text = read(".github/workflows/ci.yml");
    let lines: Vec<&str> = text.lines().collect();
    let gate = lines
        .iter()
        .position(|line| *line == "  gate:")
        .expect("gate job");
    let needs = lines[gate..]
        .iter()
        .find(|line| line.starts_with("    needs:"))
        .expect("gate needs");
    assert!(needs.contains("test-raft-candidate"), "{needs}");
}

#[test]
fn verify_raft_has_a_local_mode_and_keeps_every_step() {
    let text = read("k8s/gke-test-job-raft/verify-raft.sh");
    assert!(text.contains("KEEP_LOCAL_PORTS"), "no local port mode");
    for step in 1..=6 {
        let marker = format!("[keep] step {step}:");
        assert!(text.contains(&marker), "missing {marker}");
    }
    assert!(text.contains("[keep] PASS: raft 3 replicas + leader failover + durability"));
}

#[test]
fn harness_line_matches_the_serve_log() {
    let harness = read("scripts/tests/verify-raft-local.sh");
    let serve = read("crates/keep/src/bin/keep/serve.rs");
    assert!(
        harness.contains(RAFT_LINE),
        "harness does not wait for the raft line"
    );
    assert!(
        serve.contains(RAFT_LINE),
        "serve.rs no longer logs the raft line"
    );
    assert!(
        harness.contains("--kubectl"),
        "harness has no kubectl shim mode"
    );
    assert!(harness.contains("readyz"), "harness does not poll readyz");
}

#[test]
fn single_topology_is_gated_by_the_replicas_env() {
    let serve = read("crates/keep/src/bin/keep/serve.rs");
    assert!(serve.contains("raft_runtime::replica_mode()"));
}
