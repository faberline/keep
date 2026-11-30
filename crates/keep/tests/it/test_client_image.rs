//! The keep test client image (`Dockerfile.test-client`, built by
//! `keep-test-client-image.yml`) is the small image of the GKE acceptance
//! Jobs: `bash`, `curl`, `jq` and a checked `kubectl`. The files are read as
//! text. The client image must not build the keep server.

const CLIENT_DOCKERFILE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../Dockerfile.test-client");
const CLIENT_WORKFLOW: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../.github/workflows/keep-test-client-image.yml"
);

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

#[test]
fn dockerfile_pins_alpine_by_digest() {
    let text = read(CLIENT_DOCKERFILE);
    let pinned = text
        .lines()
        .filter_map(|l| l.strip_prefix("FROM alpine:3.22@sha256:"))
        .any(|digest| digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(
        pinned,
        "Dockerfile.test-client has no `FROM alpine:3.22@sha256:<64 hex>` line"
    );
}

#[test]
fn dockerfile_has_the_four_tools_and_checks_kubectl() {
    let text = read(CLIENT_DOCKERFILE);
    assert!(
        text.contains("apk add --no-cache bash curl jq"),
        "Dockerfile.test-client does not install bash, curl and jq"
    );
    assert!(
        text.contains("sha256sum -c"),
        "Dockerfile.test-client does not check kubectl with sha256sum -c"
    );
    assert!(
        text.contains("kubectl"),
        "Dockerfile.test-client does not install kubectl"
    );
}

#[test]
fn dockerfile_runs_as_nonroot() {
    let text = read(CLIENT_DOCKERFILE);
    assert!(
        text.lines().any(|l| l == "USER 65532:65532"),
        "Dockerfile.test-client has no `USER 65532:65532` line"
    );
}

#[test]
fn workflow_pushes_client_image_by_digest() {
    let text = read(CLIENT_WORKFLOW);
    for needle in [
        "keep-test-client:sha-",
        "file: Dockerfile.test-client",
        "workflow_call:",
        "steps.push.outputs.digest",
    ] {
        assert!(
            text.contains(needle),
            "keep-test-client-image.yml does not contain `{needle}`"
        );
    }
    assert!(
        !text.contains("latest"),
        "keep-test-client-image.yml must not mention or use a `latest` tag"
    );
}

#[test]
fn workflow_does_not_build_the_server_image() {
    let text = read(CLIENT_WORKFLOW);
    assert!(
        !text.lines().any(|l| l.trim() == "file: Dockerfile"),
        "keep-test-client-image.yml builds the server Dockerfile"
    );
    assert!(
        !text.contains("CARGO_FEATURES"),
        "keep-test-client-image.yml passes CARGO_FEATURES; the client image has no Rust build"
    );
}
