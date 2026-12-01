//! GKE test Jobs use the small keep test client image (`keep-test-client`,
//! built by `keep-test-client-image.yml`) instead of `alpine/k8s`, request the
//! ephemeral storage they need, and the acceptance workflow passes the
//! digest-pinned image to them. These tests read repository files as text; no
//! kubectl, shellcheck or workflow is run.

use std::path::Path;

fn read(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(&full)
        .unwrap_or_else(|error| panic!("read {}: {error}", full.display()))
}

#[test]
fn test_jobs_use_the_client_image_name() {
    for job in [
        "k8s/gke-test-job/job.yaml",
        "k8s/gke-test-job-raft/job.yaml",
    ] {
        let text = read(job);
        assert!(
            text.contains("image: keep-test-client"),
            "{job} does not use the image name keep-test-client"
        );
        assert!(!text.contains("alpine/k8s"), "{job} still uses alpine/k8s");
    }
}

#[test]
fn test_jobs_request_ephemeral_storage() {
    for job in [
        "k8s/gke-test-job/job.yaml",
        "k8s/gke-test-job-raft/job.yaml",
    ] {
        let text = read(job);
        assert!(
            text.contains("ephemeral-storage: 100Mi"),
            "{job} has no ephemeral-storage request of 100Mi"
        );
        assert!(
            text.contains("ephemeral-storage: 500Mi"),
            "{job} has no ephemeral-storage limit of 500Mi"
        );
    }
}

#[test]
fn acceptance_sets_the_client_image() {
    let workflow = read(".github/workflows/gke-acceptance.yml");
    for needle in [
        "TEST_IMAGE: ${{ needs.build-client.outputs.image }}",
        "TEST_IMAGE_NAME: keep-test-client",
        "keep-test-client-image.yml",
        "needs: [build-keep, build-client]",
        "aa4cfbecd61463e95116cd6ef180e319d6ddbabc",
    ] {
        assert!(
            workflow.contains(needle),
            "gke-acceptance.yml lacks {needle}"
        );
    }
}
