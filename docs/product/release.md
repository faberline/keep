# Release receipt for keep

A keep release needs two pieces of evidence: the candidate build and a
passed paid GKE acceptance run. The receipt is the sanitized record of that
run. The `keep-release` workflow takes the receipt and its sidecar as inputs.

## Inputs of keep-release

`.github/workflows/keep-release.yml` takes seven dispatch inputs:

| Input | Value |
|---|---|
| `version` | The exact keep semver, without the `keep@` prefix. |
| `candidate_run_id` | The run ID of the successful `keep-release-candidate` run. |
| `candidate_run_attempt` | The run attempt of that candidate run. |
| `gke_receipt_b64` | The base64 text of `keep-gke-receipt.json`. |
| `gke_receipt_sha256` | The SHA-256 of `keep-gke-receipt.json`. |
| `gke_receipt_sidecar_b64` | The base64 text of `keep-gke-receipt.json.sha256`. |
| `gke_receipt_sidecar_sha256` | The SHA-256 of `keep-gke-receipt.json.sha256`. |

## Make the receipt

Run these commands in a keep checkout at the candidate commit. Install `aw`
0.7.87 or newer, and sign in to `gh`. An older `aw release-receipt` refuses
every keep acceptance run, because the `build-client` job always runs
(aw#811). Replace each `<...>` with the value of the run. `<candidate_run_id>` and `<candidate_run_attempt>` name the candidate
run. `<acceptance_run_id>` and `<acceptance_run_attempt>` name the paid
`gke-acceptance` run.

```bash
gh run download <candidate_run_id> --repo faberline/keep -n keep-release-candidate-<candidate_run_id>-<candidate_run_attempt> -D candidate
gh run download <acceptance_run_id> --repo faberline/keep -n gke-acceptance-evidence-<acceptance_run_id>-<acceptance_run_attempt> -D evidence
gh run view <acceptance_run_id> --repo faberline/keep --json databaseId,attempt,conclusion,status,url,headSha,event,workflowName,displayTitle,jobs > gh-run.json
aw release-receipt --app keep --backend gke-acceptance --candidate-manifest candidate/final-candidate-manifest.json --gh-run gh-run.json --evidence-dir evidence --output keep-gke-receipt.json
sha256sum keep-gke-receipt.json | cut -d ' ' -f 1
sha256sum keep-gke-receipt.json.sha256 | cut -d ' ' -f 1
base64 -w0 keep-gke-receipt.json
base64 -w0 keep-gke-receipt.json.sha256
```

## Map to the inputs

The four last commands give the four receipt values, in this order:

1. The first `sha256sum` line (of `keep-gke-receipt.json`) is `gke_receipt_sha256`.
2. The second `sha256sum` line (of `keep-gke-receipt.json.sha256`) is `gke_receipt_sidecar_sha256`.

Each `sha256sum` line prints only the 64 lowercase hex characters of the
hash, because `cut` removes the file name. Enter that value as it is.
3. The first `base64` output is `gke_receipt_b64`.
4. The second `base64` output is `gke_receipt_sidecar_b64`.

`candidate_run_id` and `candidate_run_attempt` are the numbers of the
candidate run, as in the first command.

## Why verdict.txt is one line

A raft run (`topology: raft`) prints its own verdict line,
`[keep] PASS: raft 3 replicas + leader failover + durability`. The
acceptance workflow keeps that line in `keep/verdict-topology.txt`. It writes
the receipt line, `[keep] PASS: readyz + round-trip + durability`, to
`keep/verdict.txt`. `aw release-receipt` accepts a `verdict.txt` that holds
exactly one line, so the receipt line is the one it reads. The raft script
proves the three words of that line: readyz on every pod, a value read back
by every pod, and durability across a leader delete.

## Tag the release

The clone that runs `scripts/release/promote.sh` must have push credentials
for `faberline/keep`, for example an SSH remote. The script pushes the
annotated tag with `git push origin refs/tags/<tag>`. A fresh HTTPS clone
with no git credentials fails at that tag push.

When the push fails, nothing reached GitHub. A rerun with the same identity
(the same version and the same commit) is safe: change the remote to one
that has credentials, then run `promote.sh` again.

## Refusals

When a receipt input is wrong, `aw release-receipt` prints
`GKE receipt refused: <reason>` on stderr and writes no file. Fix the cause
named in the reason, then run the commands again.
