//! GKE raft overlay: the 3-replica raft topology of the shared test cluster
//! renders from its own overlay and Job, the single-replica overlay stays as
//! it was, and the acceptance workflow runs only by hand. These tests read
//! repository files as text; no kubectl, shellcheck or workflow is run.

use std::path::Path;

fn read(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(&full)
        .unwrap_or_else(|error| panic!("read {}: {error}", full.display()))
}

#[test]
fn raft_overlay_has_three_replicas_and_raft_env() {
    let overlay = read("k8s/overlays/gke-test-raft/kustomization.yaml");
    assert!(
        overlay.contains("count: 3"),
        "raft overlay has no `count: 3`"
    );
    assert!(
        overlay.contains("value: Parallel"),
        "raft overlay does not set podManagementPolicy to Parallel"
    );
    for name in [
        "SHARD_COUNT",
        "REPLICAS_PER_SHARD",
        "VOTER_COUNT",
        "KEEP_HEADLESS_SERVICE",
        "KEEP_RAFT_MEMBERS_PER_SHARD",
    ] {
        assert!(
            overlay.contains(name),
            "raft overlay does not set the env {name}"
        );
    }
}

#[test]
fn raft_overlay_keeps_single_overlay_untouched() {
    let overlay = read("k8s/overlays/gke-test/kustomization.yaml");
    assert!(
        overlay.contains("count: 1"),
        "the single overlay no longer has `count: 1`"
    );
}

#[test]
fn raft_verify_script_has_all_steps() {
    let script = read("k8s/gke-test-job-raft/verify-raft.sh");
    for step in 1..=6 {
        let marker = format!("[keep] step {step}:");
        assert!(script.contains(&marker), "verify-raft.sh lacks {marker}");
    }
    assert!(
        script.contains("[keep] PASS: raft 3 replicas + leader failover + durability"),
        "verify-raft.sh lacks the pass line"
    );
    assert!(
        script.contains("is_leader"),
        "verify-raft.sh does not read is_leader"
    );
}

#[test]
fn acceptance_workflow_has_topology_input_and_no_new_trigger() {
    let workflow = read(".github/workflows/gke-acceptance.yml");
    assert!(
        workflow.contains("topology:"),
        "workflow has no topology input"
    );
    assert!(
        workflow.contains("k8s/overlays/gke-test-raft"),
        "workflow does not select the raft overlay"
    );
    assert!(
        workflow.contains("workflow_dispatch:"),
        "workflow lost its workflow_dispatch trigger"
    );
    // Only the trigger block (before `permissions:`) decides when the run
    // starts. Comment lines may name the triggers, so check trigger keys only.
    let head = workflow
        .split("\npermissions:")
        .next()
        .expect("workflow has no permissions block");
    for trigger in ["pull_request", "push", "schedule"] {
        let key = format!("{trigger}:");
        let found = head
            .lines()
            .any(|line| !line.trim_start().starts_with('#') && line.trim_start().starts_with(&key));
        assert!(!found, "workflow has a new trigger `{trigger}`");
    }
}

#[test]
fn ci_renders_raft_overlay() {
    let ci = read(".github/workflows/ci.yml");
    assert!(
        ci.contains("kubectl kustomize k8s/overlays/gke-test-raft"),
        "ci.yml does not render the raft overlay"
    );
    assert!(
        ci.contains("shellcheck -x -S warning k8s/gke-test-job-raft/verify-raft.sh"),
        "ci.yml does not shellcheck verify-raft.sh"
    );
}

#[test]
fn acceptance_workflow_pins_current_aw_ref() {
    let workflow = read(".github/workflows/gke-acceptance.yml");
    assert!(
        workflow.contains("aa4cfbecd61463e95116cd6ef180e319d6ddbabc"),
        "gke-acceptance.yml does not pin the current aw revision aa4cfbe"
    );
    assert!(
        !workflow.contains("9a304b5900c7fc06f0941476794f215a93508f92"),
        "gke-acceptance.yml still pins the old aw revision 9a304b5"
    );
}

#[test]
fn all_workflows_pin_one_aw_commit() {
    const NEW: &str = "aa4cfbecd61463e95116cd6ef180e319d6ddbabc";
    const OLD1: &str = "4418dec403edb539db4385418c78e2ed607b5843";
    const OLD2: &str = "df50599e6e52e6459d3b40450a02b4333cd5f50c";
    for path in [
        ".github/workflows/ci.yml",
        ".github/workflows/keep-release.yml",
        ".github/workflows/gke-acceptance.yml",
    ] {
        let text = read(path);
        assert!(
            text.contains(NEW),
            "{path} does not pin the aw commit {NEW}"
        );
        assert!(
            !text.contains(OLD1),
            "{path} still pins the old aw commit {OLD1}"
        );
        assert!(
            !text.contains(OLD2),
            "{path} still pins the old aw commit {OLD2}"
        );
    }
}

#[test]
fn acceptance_workflow_writes_receipt_verdict() {
    let workflow = read(".github/workflows/gke-acceptance.yml");
    assert!(
        workflow.contains("verdict-topology.txt"),
        "gke-acceptance.yml does not keep the topology verdict in verdict-topology.txt"
    );
    assert!(
        workflow.contains("[keep] PASS: readyz + round-trip + durability"),
        "gke-acceptance.yml lacks the receipt verdict line"
    );
    assert!(
        workflow.contains("raft 3 replicas + leader failover + durability"),
        "gke-acceptance.yml lost the raft verdict line"
    );
}

#[test]
fn raft_overlay_requests_fit_n4_standard_2() {
    let overlay = read("k8s/overlays/gke-test-raft/kustomization.yaml");
    assert!(
        overlay.contains("path: /spec/template/spec/containers/0/resources/requests"),
        "raft overlay does not replace the container requests"
    );
    assert!(
        overlay.contains("cpu: \"1\"") && overlay.contains("memory: 3Gi"),
        "raft overlay requests do not fit an n4-standard-2 node (cpu 1, memory 3Gi)"
    );
    assert!(
        !overlay.contains("e2-standard-4"),
        "raft overlay header still names the old pool machine e2-standard-4"
    );
    assert!(
        overlay.contains("faberline.dev/pool: keep-server")
            && overlay.contains("value: keep-server"),
        "raft overlay does not select the keep-server pool"
    );
    let job = read("k8s/gke-test-job-raft/job.yaml");
    assert!(
        job.contains("imagePullSecrets") && job.contains("ghcr-pull"),
        "raft client Job does not use the ghcr-pull pull secret"
    );
}

#[test]
fn release_doc_names_the_receipt_commands() {
    let doc = read("docs/product/release.md");
    for needle in [
        "aw release-receipt --app keep --backend gke-acceptance",
        "--evidence-dir",
        "--gh-run",
        "--candidate-manifest",
        "keep-gke-receipt.json.sha256",
        "gke_receipt_b64",
        "gke_receipt_sidecar_sha256",
        "sha256sum keep-gke-receipt.json | cut -d ' ' -f 1",
    ] {
        assert!(
            doc.contains(needle),
            "docs/product/release.md does not name `{needle}`"
        );
    }
}
