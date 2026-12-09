# Ignored tests

Every `#[ignore]` test in `crates/` has one row in the table below. The test
`ignored_tests::every_ignored_test_has_a_row` (in `crates/keep/tests/it/ignored_tests.rs`)
fails when an `#[ignore]` test has no row. A row names the file and the test
function, the reason, and what runs it.

| File | Test | Reason | Runs in |
|---|---|---|---|
| `crates/keep/tests/it/quickstart_image.rs` | `quickstart_runs_on_the_image` | needs docker and the `keep:local` image | CI job `test-quickstart-image` of `.github/workflows/ci.yml`: `cargo test --locked -p keep --test it quickstart_image::quickstart_runs_on_the_image -- --ignored --exact` |
| `crates/keep/tests/perf_gate_vs_kv.rs` | `competitive_perf_gate` | release-only: needs docker, the `keep-bench:gate` image and about 20 minutes | `.github/workflows/keep-perf-gate.yml` and `.github/workflows/release.yml`: `cargo test --locked --release -p keep --test perf_gate_vs_kv competitive_perf_gate -- --ignored --exact --nocapture --test-threads=1` |
| `crates/keep/tests/it/benchmark_keep_competitor_performance_meter_gate.rs` | `keep_competitor_performance_meter_gate` | AW EC gate: it runs `vat run meter-efficiency`, and no CI job installs `vat` | no CI job; run by hand or by `aw health --verify-ec`: `cargo test --locked -p keep --test it -- --ignored --exact benchmark_keep_competitor_performance_meter_gate::keep_competitor_performance_meter_gate` |
| `crates/keep/tests/it/security_keep_security_hardening_runtime.rs` | `keep_security_hardening_runtime` | AW EC gate: it runs `vat run security-runtime`, and no CI job installs `vat` | no CI job; run by hand or by `aw health --verify-ec`: `cargo test --locked -p keep --test it -- --ignored --exact security_keep_security_hardening_runtime::keep_security_hardening_runtime` |
