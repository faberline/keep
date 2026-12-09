//! isolation: the nightly perf gate runs this binary alone in release mode with --test-threads=1.
//! Judging logic of the competitor ratchet gate (issue #2): keep vs RESP KV servers.
//!
//! Every ratio is oriented so higher is better for keep: throughput is
//! `keep / peer`, p99 latency is `peer / keep`. A `ratchet` cell fails when
//! `ratio < max(min_ratio, ratchet × baseline)`; a `report` cell never fails.
//! The gate fails closed on malformed cells.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const BASELINE_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/perf-baseline.json");
const BASELINE_SCHEMA: &str = "keep.perf_baseline/1";
const REPORT_SCHEMA: &str = "keep.bench_compare/1";
/// Schema of the absolute report that the nightly workflow publishes.
const PUBLISHED_SCHEMA: &str = "keep.perf_report/1";
const REPORT_PATH_DEFAULT: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/perf-report.json");
const TIERS: [&str; 2] = ["ram", "tiered"];
const CORES: [u32; 2] = [1, 4];
const PHASES: [&str; 3] = ["SET", "GET", "CAS"];
const TARGETS: [&str; 5] = ["keep", "redis", "dragonfly", "keydb", "garnet"];
/// Peers whose cells are hard ratchets.
const RATCHET_PEERS: [&str; 2] = ["redis", "dragonfly"];
/// keep 4-core vs keep 1-core throughput (report-only scaling cells).
const SCALING_PEER: &str = "keep-1c";
const SERVER_NAME: &str = "keep-perf-srv";
const DEFAULT_RETRY_TRIALS: usize = 7;

// ===========================================================================
// Judging logic (pure)
// ===========================================================================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Metric {
    Ops,
    P99,
}

impl Metric {
    fn name(self) -> &'static str {
        match self {
            Self::Ops => "ops",
            Self::P99 => "p99",
        }
    }
}

fn cell_key(tier: &str, cores: u32, phase: &str, metric: Metric, peer: &str) -> String {
    format!("{tier}/{cores}c/{phase}/{}/{peer}", metric.name())
}

#[derive(Debug, PartialEq)]
struct CellId<'a> {
    tier: &'a str,
    cores: u32,
    phase: &'a str,
    metric: Metric,
    peer: &'a str,
}

fn parse_cell_key(key: &str) -> Result<CellId<'_>, String> {
    let bad = || format!("malformed cell key `{key}` (want tier/Nc/PHASE/metric/peer)");
    let parts: Vec<&str> = key.split('/').collect();
    let [tier, cores, phase, metric, peer] = parts[..] else {
        return Err(bad());
    };
    let cores = cores
        .strip_suffix('c')
        .and_then(|c| c.parse().ok())
        .ok_or_else(bad)?;
    let metric = match metric {
        "ops" => Metric::Ops,
        "p99" => Metric::P99,
        _ => return Err(bad()),
    };
    let peer_ok = TARGETS[1..].contains(&peer) || peer == SCALING_PEER;
    if !TIERS.contains(&tier) || !PHASES.contains(&phase) || !peer_ok {
        return Err(bad());
    }
    Ok(CellId {
        tier,
        cores,
        phase,
        metric,
        peer,
    })
}

/// The gate a cell for `peer` gets when it is first recorded.
fn role_for(peer: &str) -> &'static str {
    if RATCHET_PEERS.contains(&peer) {
        "ratchet"
    } else {
        "report"
    }
}

/// keep-vs-peer ratio, oriented so higher is always better for keep.
fn ratio(metric: Metric, keep: f64, peer: f64) -> Option<f64> {
    let r = match metric {
        Metric::Ops => keep / peer,
        Metric::P99 => peer / keep,
    };
    (r.is_finite() && r > 0.0).then_some(r)
}

#[derive(Debug, Clone, Copy)]
struct Policy {
    throughput_ratchet: f64,
    p99_ratchet: f64,
    max_cv: f64,
    ops_floor: f64,
    p99_floor: f64,
}

impl Policy {
    fn from_baseline(baseline: &Value) -> Result<Self, String> {
        let p = &baseline["policy"];
        let get = |k: &str| {
            p[k].as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(|| format!("baseline policy.{k} missing or not a positive number"))
        };
        Ok(Self {
            throughput_ratchet: get("throughput_ratchet")?,
            p99_ratchet: get("p99_ratchet")?,
            max_cv: get("max_cv")?,
            ops_floor: get("ops_min_ratio_factor")?,
            p99_floor: get("p99_min_ratio_factor")?,
        })
    }
    fn ratchet(&self, metric: Metric) -> f64 {
        match metric {
            Metric::Ops => self.throughput_ratchet,
            Metric::P99 => self.p99_ratchet,
        }
    }
    fn floor(&self, metric: Metric) -> f64 {
        match metric {
            Metric::Ops => self.ops_floor,
            Metric::P99 => self.p99_floor,
        }
    }
}

fn positive(cell: &Value, k: &str) -> Result<f64, String> {
    cell[k]
        .as_f64()
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| format!("`{k}` missing or not a positive number"))
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Pass { threshold: f64 },
    Fail { threshold: f64 },
    Report,
}

fn judge(cell: &Value, metric: Metric, ratio: f64, policy: &Policy) -> Result<Verdict, String> {
    match cell["gate"].as_str() {
        Some("ratchet") => {
            let baseline = positive(cell, "baseline")?;
            let min_ratio = positive(cell, "min_ratio")?;
            let threshold = min_ratio.max(policy.ratchet(metric) * baseline);
            Ok(if ratio + 1e-9 >= threshold {
                Verdict::Pass { threshold }
            } else {
                Verdict::Fail { threshold }
            })
        }
        Some("report") => Ok(Verdict::Report),
        other => Err(format!("unknown gate {other:?} (want ratchet|report)")),
    }
}

fn median(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return f64::NAN;
    }
    let mut v = xs.to_vec();
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 {
        v[m]
    } else {
        (v[m - 1] + v[m]) / 2.0
    }
}

/// Coefficient of variation (population stddev / mean); 0 for < 2 samples.
fn cv(xs: &[f64]) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let mean = xs.iter().sum::<f64>() / xs.len() as f64;
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / xs.len() as f64;
    var.sqrt() / mean
}

/// One measured cell: the median-of-trials ratio and keep's own trial-to-trial
/// variation on that metric.
#[derive(Debug, Clone)]
struct Measured {
    ratio: f64,
    keep_cv: f64,
    detail: String,
}

#[derive(Default, Debug)]
struct Outcome {
    lines: Vec<String>,
    /// Ratchet cells below threshold with a stable keep measurement.
    regressions: Vec<String>,
    /// Ratchet cells below threshold while keep itself was noisy (CV > max_cv):
    /// still a failure, reported apart so a rerun is the first response.
    unstable: Vec<String>,
    /// Cell keys of every ratchet cell below threshold (regressions and unstable ones).
    failed: Vec<String>,
    /// Anything that makes the verdict untrustworthy (fail closed).
    errors: Vec<String>,
}

impl Outcome {
    fn passed(&self) -> bool {
        self.regressions.is_empty() && self.unstable.is_empty() && self.errors.is_empty()
    }
}

fn evaluate(baseline: &Value, host: &str, measured: &BTreeMap<String, Measured>) -> Outcome {
    let mut out = Outcome::default();
    let policy = match Policy::from_baseline(baseline) {
        Ok(p) => p,
        Err(e) => {
            out.errors.push(e);
            return out;
        }
    };
    let Some(cells) = baseline["hosts"][host]["cells"].as_object() else {
        out.errors.push(format!(
            "no baseline for host class `{host}`; record one on this host with KEEP_PERF_RECORD=1"
        ));
        return out;
    };
    for (key, cell) in cells {
        let metric = match parse_cell_key(key) {
            Ok(id) => id.metric,
            Err(e) => {
                out.errors.push(e);
                continue;
            }
        };
        let Some(m) = measured.get(key) else {
            if cell["gate"] == "report" {
                out.lines
                    .push(format!("{key:<34} {:>8} {:>8}  UNAVAILABLE", "-", "-"));
            } else {
                out.errors
                    .push(format!("{key}: baseline cell was not measured"));
            }
            continue;
        };
        if !(m.ratio.is_finite() && m.ratio > 0.0) {
            out.errors.push(format!(
                "{key}: non-finite ratio {} ({})",
                m.ratio, m.detail
            ));
            continue;
        }
        let unstable = m.keep_cv > policy.max_cv;
        let flag = if unstable {
            format!("  UNSTABLE keep cv={:.1}%", m.keep_cv * 100.0)
        } else {
            String::new()
        };
        match judge(cell, metric, m.ratio, &policy) {
            Ok(Verdict::Pass { threshold }) => out.lines.push(format!(
                "{key:<34} {:>8.3} {threshold:>8.3}  ok{flag}",
                m.ratio
            )),
            Ok(Verdict::Fail { threshold }) => {
                out.failed.push(key.clone());
                out.lines.push(format!(
                    "{key:<34} {:>8.3} {threshold:>8.3}  FAIL{flag}",
                    m.ratio
                ));
                let msg = format!(
                    "{key}: ratio {:.3} < threshold {threshold:.3} ({})",
                    m.ratio, m.detail
                );
                if unstable {
                    out.unstable
                        .push(format!("{msg}; keep cv {:.1}%", m.keep_cv * 100.0));
                } else {
                    out.regressions.push(msg);
                }
            }
            Ok(Verdict::Report) => out.lines.push(format!(
                "{key:<34} {:>8.3} {:>8}  report{flag}",
                m.ratio, "-"
            )),
            Err(e) => out.errors.push(format!("{key}: {e}")),
        }
    }
    for (key, m) in measured.iter().filter(|(k, _)| !cells.contains_key(*k)) {
        out.lines.push(format!(
            "{key:<34} {:>8.3} {:>8}  NEW (not in baseline)",
            m.ratio, "-"
        ));
    }
    out
}

/// Rounds down to 4 decimals (the epsilon absorbs `0.7 * 0.8 = 0.5599…`).
fn floor4(x: f64) -> f64 {
    (x * 10_000.0 + 1e-6).floor() / 10_000.0
}

/// The next baseline after recording `measured` for `host`. Raise-only: an
/// existing cell's baseline only moves up and its `min_ratio` never moves,
/// unless `force_note` is given (then both are reset from this measurement
/// and the note is stored). New cells get `min_ratio = factor × measured`.
fn record(
    baseline: &Value,
    host: &str,
    measured: &BTreeMap<String, Measured>,
    force_note: Option<&str>,
    date: &str,
) -> Result<Value, String> {
    let policy = Policy::from_baseline(baseline)?;
    let mut next = baseline.clone();
    if !next["hosts"].is_object() {
        next["hosts"] = json!({});
    }
    let entry = next["hosts"]
        .as_object_mut()
        .expect("hosts is an object")
        .entry(host.to_string())
        .or_insert_with(|| json!({ "cores": [], "cells": {} }));
    entry["recorded"] = json!(date);
    let mut cores = host_cores(entry);
    for key in measured.keys() {
        let c = parse_cell_key(key)?.cores;
        if !cores.contains(&c) {
            cores.push(c);
        }
    }
    cores.sort_unstable();
    entry["cores"] = json!(cores);
    if let Some(note) = force_note {
        entry["note"] = json!(note);
    }
    let cells = entry["cells"]
        .as_object_mut()
        .ok_or_else(|| format!("hosts.{host}.cells is not an object"))?;
    for (key, m) in measured {
        let id = parse_cell_key(key)?;
        let value = floor4(m.ratio);
        if !(value.is_finite() && value > 0.0) {
            return Err(format!("{key}: cannot record ratio {}", m.ratio));
        }
        let min_ratio = floor4(value * policy.floor(id.metric)).max(0.0001);
        match cells.get_mut(key) {
            None => {
                cells.insert(
                    key.clone(),
                    json!({ "gate": role_for(id.peer), "baseline": value, "min_ratio": min_ratio }),
                );
            }
            Some(cell) if force_note.is_some() => {
                cell["baseline"] = json!(value);
                cell["min_ratio"] = json!(min_ratio);
            }
            Some(cell) => {
                if value > positive(cell, "baseline").map_err(|e| format!("{key}: {e}"))? {
                    cell["baseline"] = json!(value);
                }
            }
        }
    }
    Ok(next)
}

/// The server core counts a host class is gated at (`cores` in its entry;
/// hosts too small for the 4-core cells record `[1]`).
fn host_cores(entry: &Value) -> Vec<u32> {
    match entry["cores"].as_array() {
        Some(cs) => cs
            .iter()
            .filter_map(|c| c.as_u64().and_then(|c| u32::try_from(c).ok()))
            .collect(),
        None => CORES.to_vec(),
    }
}

// ===========================================================================
/// Validates one `bench_compare --format json` report for `target` at `tier`.
/// `gated` targets (keep and ratchet peers) must prove their storage mode.
fn check_report(report: &Value, target: &str, tier: &str, gated: bool) -> Result<(), String> {
    if report["schema"] != REPORT_SCHEMA {
        return Err(format!(
            "{target}: unexpected report schema {}",
            report["schema"]
        ));
    }
    if report["backend"] != target {
        return Err(format!(
            "{target}: report is for backend {}",
            report["backend"]
        ));
    }
    let errors = report["errors"]
        .as_u64()
        .ok_or("report has no error count")?;
    if errors > 0 {
        return Err(format!("{target}: {errors} failed request(s)"));
    }
    let mode = &report["mode"];
    let verified = mode["verified"].as_bool().unwrap_or(false);
    if verified && mode["tier"] != tier {
        return Err(format!(
            "{target}: wanted {tier}, server reports {}",
            mode["detail"]
        ));
    }
    // A RAM-only launch is the default for every server; a durable tier must be
    // proven by the server before its numbers can gate anything.
    if !verified && tier != "ram" && gated {
        return Err(format!(
            "{target}: {tier} mode could not be verified ({})",
            mode["detail"]
        ));
    }
    for phase in PHASES {
        let p = report["phases"]
            .as_array()
            .and_then(|ps| ps.iter().find(|p| p["phase"] == phase))
            .ok_or_else(|| format!("{target}: report has no {phase} phase"))?;
        for k in ["ops_per_sec", "p50_us", "p99_us"] {
            if !p[k].as_f64().is_some_and(|v| v.is_finite() && v >= 0.0) {
                return Err(format!("{target}: {phase}.{k} missing"));
            }
        }
    }
    Ok(())
}

fn phase_value(report: &Value, phase: &str, metric: Metric) -> Option<f64> {
    let p = report["phases"]
        .as_array()?
        .iter()
        .find(|p| p["phase"] == phase)?;
    match metric {
        Metric::Ops => p["ops_per_sec"].as_f64(),
        // A sub-microsecond p99 reports 0; clamp so the ratio stays finite.
        Metric::P99 => p["p99_us"].as_f64().map(|v| v.max(1.0)),
    }
}

/// (tier, cores, target) -> one validated report per trial.
type Runs = BTreeMap<(String, u32, String), Vec<Value>>;

fn values(reports: &[Value], phase: &str, metric: Metric) -> Option<Vec<f64>> {
    reports
        .iter()
        .map(|r| phase_value(r, phase, metric))
        .collect()
}

/// What to measure again after a failed first pass: (tier, cores) -> targets.
/// Each failed cell adds its peer and `keep`. A key that does not parse and a
/// cell of the scaling peer (`SCALING_PEER`, report-only) are skipped.
fn retry_plan(failed: &[String]) -> BTreeMap<(String, u32), BTreeSet<String>> {
    let mut plan: BTreeMap<(String, u32), BTreeSet<String>> = BTreeMap::new();
    for key in failed {
        let Ok(id) = parse_cell_key(key) else {
            continue;
        };
        if id.peer == SCALING_PEER {
            continue;
        }
        let targets = plan.entry((id.tier.to_string(), id.cores)).or_default();
        targets.insert("keep".to_string());
        targets.insert(id.peer.to_string());
    }
    plan
}

/// Appends the reports of `extra` to `base`, per (tier, cores, target) key.
fn merge_runs(base: &mut Runs, extra: Runs) {
    for (key, mut reports) in extra {
        base.entry(key).or_default().append(&mut reports);
    }
}

fn build_measured(runs: &Runs) -> BTreeMap<String, Measured> {
    let mut out = BTreeMap::new();
    for ((tier, cores, target), reports) in runs {
        if target == "keep" {
            continue;
        }
        let Some(keep) = runs.get(&(tier.clone(), *cores, "keep".to_string())) else {
            continue;
        };
        for phase in PHASES {
            for metric in [Metric::Ops, Metric::P99] {
                let (Some(k), Some(p)) =
                    (values(keep, phase, metric), values(reports, phase, metric))
                else {
                    continue;
                };
                let (km, pm) = (median(&k), median(&p));
                out.insert(
                    cell_key(tier, *cores, phase, metric, target),
                    Measured {
                        ratio: ratio(metric, km, pm).unwrap_or(f64::NAN),
                        keep_cv: cv(&k),
                        detail: format!("keep {km:.0} vs {target} {pm:.0} {}", unit(metric)),
                    },
                );
            }
        }
    }
    // keep's own multi-core scaling: 4-core throughput over 1-core.
    for tier in TIERS {
        let one = runs.get(&(tier.to_string(), 1, "keep".to_string()));
        let four = runs.get(&(tier.to_string(), 4, "keep".to_string()));
        let (Some(one), Some(four)) = (one, four) else {
            continue;
        };
        for phase in PHASES {
            let (Some(a), Some(b)) = (
                values(four, phase, Metric::Ops),
                values(one, phase, Metric::Ops),
            ) else {
                continue;
            };
            let (am, bm) = (median(&a), median(&b));
            out.insert(
                cell_key(tier, 4, phase, Metric::Ops, SCALING_PEER),
                Measured {
                    ratio: ratio(Metric::Ops, am, bm).unwrap_or(f64::NAN),
                    keep_cv: cv(&a).max(cv(&b)),
                    detail: format!("keep 4c {am:.0} vs 1c {bm:.0} ops/s"),
                },
            );
        }
    }
    out
}

fn unit(metric: Metric) -> &'static str {
    match metric {
        Metric::Ops => "ops/s",
        Metric::P99 => "us p99",
    }
}

/// Structural problems in a baseline document (empty = valid).
fn validate_baseline(baseline: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if baseline["schema"] != BASELINE_SCHEMA {
        problems.push(format!("schema must be {BASELINE_SCHEMA}"));
    }
    if let Err(e) = Policy::from_baseline(baseline) {
        problems.push(e);
    }
    for target in &TARGETS[1..] {
        match baseline["images"][target].as_str() {
            Some(img) if img.contains("@sha256:") => {}
            _ => problems.push(format!("images.{target} must be pinned by @sha256 digest")),
        }
    }
    let Some(hosts) = baseline["hosts"].as_object() else {
        problems.push("hosts must be an object".into());
        return problems;
    };
    for (host, entry) in hosts {
        let cores_ok = match &entry["cores"] {
            Value::Null => true,
            Value::Array(cs) => {
                !cs.is_empty()
                    && cs
                        .iter()
                        .all(|c| c.as_u64().is_some_and(|c| (1..=256).contains(&c)))
            }
            _ => false,
        };
        if !cores_ok {
            problems.push(format!(
                "hosts.{host}.cores must be a non-empty list of core counts"
            ));
        }
        let Some(cells) = entry["cells"].as_object().filter(|c| !c.is_empty()) else {
            problems.push(format!("hosts.{host}.cells is empty"));
            continue;
        };
        for (key, cell) in cells {
            let id = match parse_cell_key(key) {
                Ok(id) => id,
                Err(e) => {
                    problems.push(e);
                    continue;
                }
            };
            // A ratchet peer's cell may be demoted to `report` on a host class
            // where it is not trustworthy (with a host `note`); a report-only
            // peer is never promoted to a ratchet.
            match cell["gate"].as_str() {
                Some("report") => {}
                Some("ratchet") if role_for(id.peer) == "ratchet" => {}
                Some("ratchet") => problems.push(format!(
                    "{host}/{key}: {} cells are report-only, not ratchet",
                    id.peer
                )),
                other => problems.push(format!("{host}/{key}: unknown gate {other:?}")),
            }
            if cell["gate"] == "report"
                && role_for(id.peer) == "ratchet"
                && entry["note"].as_str().is_none_or(|n| n.trim().is_empty())
            {
                problems.push(format!(
                    "{host}/{key}: a demoted ratchet cell needs a host `note` saying why"
                ));
            }
            match (positive(cell, "baseline"), positive(cell, "min_ratio")) {
                (Ok(b), Ok(m)) if m <= b => {}
                (Ok(_), Ok(_)) => problems.push(format!("{host}/{key}: min_ratio > baseline")),
                (Err(e), _) | (_, Err(e)) => problems.push(format!("{host}/{key}: {e}")),
            }
        }
    }
    problems
}

/// Parses a docker size such as `12.5MiB` or `3kB` into bytes.
fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let factor = match unit.trim() {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "KiB" => 1024.0,
        "MB" => 1e6,
        "MiB" => 1024.0 * 1024.0,
        "GB" => 1e9,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * factor).round() as u64)
}

/// Parses `docker stats --format "{{.CPUPerc}}|{{.MemUsage}}"`, such as
/// `87.45%|12.5MiB / 7.7GiB`, into (CPU percent, memory bytes).
fn parse_stats_line(line: &str) -> Option<(f64, u64)> {
    let (cpu, mem) = line.split_once('|')?;
    let cpu: f64 = cpu.trim().strip_suffix('%')?.parse().ok()?;
    let used = mem.split(" / ").next()?;
    Some((cpu, parse_size(used)?))
}

/// The value of one phase field of a bench report.
fn phase_field(report: &Value, phase: &str, field: &str) -> Option<f64> {
    let p = report["phases"]
        .as_array()?
        .iter()
        .find(|p| p["phase"] == phase)?;
    p[field].as_f64()
}

/// The median of the trials that have the value; JSON null when none has it.
fn median_of(reports: &[Value], pick: impl Fn(&Value) -> Option<f64>) -> Value {
    let xs: Vec<f64> = reports.iter().filter_map(&pick).collect();
    if xs.is_empty() {
        Value::Null
    } else {
        json!(median(&xs))
    }
}

/// One row per (tier, cores, target, phase), each number the median over the trials.
fn published_rows(runs: &Runs) -> Vec<Value> {
    let mut rows = Vec::new();
    for ((tier, cores, target), reports) in runs {
        for phase in PHASES {
            rows.push(json!({
                "tier": tier,
                "cores": cores,
                "target": target,
                "phase": phase,
                "ops_per_sec": median_of(reports, |r| phase_field(r, phase, "ops_per_sec")),
                "p50_us": median_of(reports, |r| phase_field(r, phase, "p50_us")),
                "p99_us": median_of(reports, |r| phase_field(r, phase, "p99_us")),
                "cpu_percent": median_of(reports, |r| r["resources"]["cpu_percent"].as_f64()),
                "mem_bytes": median_of(reports, |r| r["resources"]["mem_bytes"].as_f64()),
            }));
        }
    }
    rows
}

fn published_report(runs: &Runs, host_class: &str) -> Value {
    json!({
        "schema": PUBLISHED_SCHEMA,
        "host_class": host_class,
        "rows": published_rows(runs),
    })
}

/// (target, message) for each row field that is not a finite number >= 0, and for a bad shape.
fn published_problems(report: &Value) -> Vec<(String, String)> {
    let mut problems = Vec::new();
    if report["schema"] != PUBLISHED_SCHEMA {
        problems.push((
            "keep".to_string(),
            format!("unexpected report schema {}", report["schema"]),
        ));
    }
    let Some(rows) = report["rows"].as_array() else {
        problems.push(("keep".to_string(), "report has no rows array".to_string()));
        return problems;
    };
    if rows.is_empty() {
        problems.push(("keep".to_string(), "report has no rows".to_string()));
    }
    for row in rows {
        let target = row["target"].as_str().unwrap_or("?").to_string();
        for field in [
            "ops_per_sec",
            "p50_us",
            "p99_us",
            "cpu_percent",
            "mem_bytes",
        ] {
            if !row[field]
                .as_f64()
                .is_some_and(|v| v.is_finite() && v >= 0.0)
            {
                let cell = format!(
                    "{}/{}c/{}/{}",
                    row["tier"].as_str().unwrap_or("?"),
                    row["cores"],
                    target,
                    row["phase"].as_str().unwrap_or("?"),
                );
                problems.push((target.clone(), format!("{cell}: {field} missing")));
            }
        }
    }
    problems
}

/// A markdown table of the published rows, for the job summary.
fn published_markdown(report: &Value) -> String {
    let mut out = format!(
        "Host class: {}\n\n",
        report["host_class"].as_str().unwrap_or("?")
    );
    out.push_str(
        "| Tier | Cores | Target | Phase | ops/s | p50 us | p99 us | CPU % | Memory MiB |\n",
    );
    out.push_str("|---|---|---|---|---|---|---|---|---|\n");
    let rows = report["rows"].as_array().cloned().unwrap_or_default();
    for row in &rows {
        let num = |field: &str, digits: usize| match row[field].as_f64() {
            Some(v) => format!("{v:.digits$}"),
            None => "n/a".to_string(),
        };
        let mem = match row["mem_bytes"].as_f64() {
            Some(v) => format!("{:.1}", v / 1048576.0),
            None => "n/a".to_string(),
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            row["tier"].as_str().unwrap_or("?"),
            row["cores"],
            row["target"].as_str().unwrap_or("?"),
            row["phase"].as_str().unwrap_or("?"),
            num("ops_per_sec", 0),
            num("p50_us", 0),
            num("p99_us", 0),
            num("cpu_percent", 1),
            mem,
        ));
    }
    out
}

// Unit tests (synthetic data)
// ===========================================================================

fn synthetic_baseline(cells: Value) -> Value {
    json!({
        "schema": BASELINE_SCHEMA,
        "policy": {
            "throughput_ratchet": 0.85,
            "p99_ratchet": 0.70,
            "max_cv": 0.10,
            "ops_min_ratio_factor": 0.8,
            "p99_min_ratio_factor": 0.6
        },
        "images": {
            "redis": "redis:8.4@sha256:00",
            "dragonfly": "dragonfly@sha256:00",
            "keydb": "keydb@sha256:00",
            "garnet": "garnet@sha256:00"
        },
        "hosts": { "h": { "recorded": "2026-01-01", "cells": cells } }
    })
}

fn policy() -> Policy {
    Policy::from_baseline(&synthetic_baseline(json!({}))).unwrap()
}

fn m(ratio: f64) -> Measured {
    Measured {
        ratio,
        keep_cv: 0.01,
        detail: "synthetic".into(),
    }
}

#[test]
fn ratio_is_oriented_higher_is_better_for_keep() {
    assert_eq!(ratio(Metric::Ops, 200.0, 100.0), Some(2.0));
    assert_eq!(ratio(Metric::P99, 50.0, 100.0), Some(2.0));
    assert_eq!(ratio(Metric::Ops, 0.0, 100.0), None);
    assert_eq!(ratio(Metric::Ops, 100.0, 0.0), None);
    assert_eq!(ratio(Metric::P99, f64::NAN, 1.0), None);
}

#[test]
fn cell_keys_round_trip_and_reject_garbage() {
    let key = cell_key("tiered", 4, "CAS", Metric::P99, "redis");
    assert_eq!(key, "tiered/4c/CAS/p99/redis");
    assert_eq!(
        parse_cell_key(&key).unwrap(),
        CellId {
            tier: "tiered",
            cores: 4,
            phase: "CAS",
            metric: Metric::P99,
            peer: "redis"
        }
    );
    for bad in [
        "ram/1c/SET/ops",
        "ram/1/SET/ops/redis",
        "disk/1c/SET/ops/redis",
        "ram/1c/DEL/ops/redis",
        "ram/1c/SET/p50/redis",
        "ram/1c/SET/ops/memcached",
        "ram/1c/SET/ops/keep",
    ] {
        assert!(parse_cell_key(bad).is_err(), "{bad} should be rejected");
    }
}

#[test]
fn judge_uses_max_of_min_ratio_and_ratcheted_baseline() {
    let p = policy();
    let cell = json!({ "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.5 });
    assert_eq!(
        judge(&cell, Metric::Ops, 0.86, &p).unwrap(),
        Verdict::Pass { threshold: 0.85 }
    );
    assert_eq!(
        judge(&cell, Metric::Ops, 0.84, &p).unwrap(),
        Verdict::Fail { threshold: 0.85 }
    );
    // p99 is ratcheted looser (0.70).
    assert!(matches!(
        judge(&cell, Metric::P99, 0.71, &p).unwrap(),
        Verdict::Pass { .. }
    ));
    // A committed min_ratio above the ratcheted baseline wins.
    let floor = json!({ "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.95 });
    assert_eq!(
        judge(&floor, Metric::Ops, 0.9, &p).unwrap(),
        Verdict::Fail { threshold: 0.95 }
    );
    let report = json!({ "gate": "report", "baseline": 9.0, "min_ratio": 9.0 });
    assert_eq!(
        judge(&report, Metric::Ops, 0.01, &p).unwrap(),
        Verdict::Report
    );
}

#[test]
fn judge_fails_closed_on_malformed_cells() {
    let p = policy();
    for cell in [
        json!({ "gate": "win", "baseline": 1.0, "min_ratio": 0.5 }),
        json!({ "baseline": 1.0, "min_ratio": 0.5 }),
        json!({ "gate": "ratchet", "min_ratio": 0.5 }),
        json!({ "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.0 }),
        json!({ "gate": "ratchet", "baseline": "1.0", "min_ratio": 0.5 }),
    ] {
        assert!(judge(&cell, Metric::Ops, 1.0, &p).is_err(), "{cell}");
    }
}

#[test]
fn median_and_cv() {
    assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
    assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
    assert!(median(&[]).is_nan());
    assert_eq!(cv(&[5.0]), 0.0);
    assert_eq!(cv(&[10.0, 10.0, 10.0]), 0.0);
    assert!((cv(&[9.0, 11.0]) - 0.1).abs() < 1e-12);
}

#[test]
fn parse_size_reads_docker_units() {
    assert_eq!(parse_size("12.5MiB"), Some(13107200));
    assert_eq!(parse_size("3kB"), Some(3000));
    assert_eq!(parse_size("1KiB"), Some(1024));
    assert_eq!(parse_size("800B"), Some(800));
    assert_eq!(parse_size("1GiB"), Some(1073741824));
    assert_eq!(parse_size("7parsecs"), None);
    assert_eq!(parse_size(""), None);
}

#[test]
fn parse_stats_line_reads_cpu_and_memory() {
    assert_eq!(
        parse_stats_line("87.45%|12.5MiB / 7.7GiB"),
        Some((87.45, 13107200))
    );
    assert_eq!(parse_stats_line("garbage"), None);
    assert_eq!(parse_stats_line("--|--"), None);
}

#[test]
fn published_rows_take_the_median_of_the_trials() {
    let keep: Vec<Value> = [100.0, 90.0, 110.0]
        .iter()
        .map(|&o| report("keep", "ram", true, 0, o, 100))
        .collect();
    let redis: Vec<Value> = [100.0, 90.0, 110.0]
        .iter()
        .map(|&o| report("redis", "ram", true, 0, o, 100))
        .collect();
    let runs: Runs = BTreeMap::from([
        (("ram".to_string(), 1, "keep".to_string()), keep),
        (("ram".to_string(), 1, "redis".to_string()), redis),
    ]);
    let published = published_report(&runs, "test-class");
    let rows = published["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2 * 3, "2 targets x 3 phases");
    let row = rows
        .iter()
        .find(|r| r["target"] == "keep" && r["phase"] == "SET")
        .expect("keep SET row");
    assert_eq!(row["ops_per_sec"], 100.0);
    assert_eq!(row["p50_us"], 50.0);
    assert_eq!(row["cpu_percent"], 50.0);
    assert_eq!(row["mem_bytes"], 1048576.0);
}

#[test]
fn a_report_without_a_field_is_a_problem() {
    let runs = ram_1c_runs(
        ram_trials("keep", 100.0, 3),
        ram_trials("dragonfly", 50.0, 3),
    );
    let good = published_report(&runs, "test-class");
    assert!(
        published_problems(&good).is_empty(),
        "{:?}",
        published_problems(&good)
    );
    for field in ["p50_us", "cpu_percent", "mem_bytes"] {
        let mut bad = good.clone();
        bad["rows"][0][field] = Value::Null;
        let problems = published_problems(&bad);
        assert_eq!(problems.len(), 1, "{field}: {problems:?}");
        assert!(problems[0].1.contains(field), "{field}: {problems:?}");
    }
    let mut bad = good.clone();
    bad["schema"] = json!("other/1");
    let problems = published_problems(&bad);
    assert!(problems.iter().any(|(t, _)| t == "keep"), "{problems:?}");
}

#[test]
fn published_markdown_lists_every_row() {
    let runs = ram_1c_runs(
        ram_trials("keep", 100.0, 3),
        ram_trials("dragonfly", 50.0, 3),
    );
    let published = published_report(&runs, "test-class");
    let md = published_markdown(&published);
    assert!(md.contains(
        "| Tier | Cores | Target | Phase | ops/s | p50 us | p99 us | CPU % | Memory MiB |"
    ));
    let rows = published["rows"].as_array().unwrap().len();
    let data = md.lines().filter(|l| l.starts_with("| ram |")).count();
    assert_eq!(data, rows);

    let mut gap = published.clone();
    gap["rows"][0]["cpu_percent"] = Value::Null;
    assert!(published_markdown(&gap).contains("| n/a |"));
}

#[test]
fn a_trial_without_resources_gives_null() {
    let mut trials = ram_trials("keep", 100.0, 2);
    for t in &mut trials {
        t.as_object_mut().unwrap().remove("resources");
    }
    let runs = ram_1c_runs(trials, ram_trials("dragonfly", 50.0, 2));
    let published = published_report(&runs, "test-class");
    let row = published["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["target"] == "keep" && r["phase"] == "SET")
        .expect("keep SET row");
    assert!(row["cpu_percent"].is_null());
    assert!(row["mem_bytes"].is_null());
    assert_eq!(row["ops_per_sec"], 100.0);
    let problems = published_problems(&published);
    assert!(problems
        .iter()
        .any(|(t, m)| t == "keep" && m.contains("cpu_percent")));
}

#[test]
fn a_report_without_rows_is_a_problem() {
    let runs = ram_1c_runs(
        ram_trials("keep", 100.0, 3),
        ram_trials("dragonfly", 50.0, 3),
    );
    let mut empty = published_report(&runs, "test-class");
    empty["rows"] = json!([]);
    assert!(published_problems(&empty).iter().any(|(t, _)| t == "keep"));
    let mut missing = published_report(&runs, "test-class");
    missing["rows"] = Value::Null;
    assert!(published_problems(&missing)
        .iter()
        .any(|(t, _)| t == "keep"));
}

#[test]
fn sampler_takes_mean_cpu_and_max_memory() {
    let sampler = Sampler {
        stop: Arc::new(AtomicBool::new(false)),
        handle: std::thread::spawn(|| vec![(40.0, 1000), (60.0, 3000)]),
    };
    let res = sampler.finish().expect("two samples");
    assert_eq!(res["cpu_percent"], 50.0);
    assert_eq!(res["mem_bytes"], 3000);
    assert_eq!(res["samples"], 2);
    let none = Sampler {
        stop: Arc::new(AtomicBool::new(false)),
        handle: std::thread::spawn(Vec::new),
    };
    assert!(none.finish().is_none());
}

#[test]
fn check_report_requires_p50() {
    let mut r = report("keep", "ram", true, 0, 100.0, 100);
    assert!(check_report(&r, "keep", "ram", true).is_ok());
    r["phases"][0].as_object_mut().unwrap().remove("p50_us");
    assert!(check_report(&r, "keep", "ram", true).is_err());
}

#[test]
fn role_for_ratchets_only_the_hard_peers() {
    assert_eq!(role_for("redis"), "ratchet");
    assert_eq!(role_for("dragonfly"), "ratchet");
    assert_eq!(role_for("keydb"), "report");
    assert_eq!(role_for("garnet"), "report");
    assert_eq!(role_for("keep-1c"), "report");
}

#[test]
fn evaluate_passes_when_every_cell_holds() {
    let baseline = synthetic_baseline(json!({
        "ram/1c/SET/ops/redis": { "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.8 },
        "ram/1c/SET/ops/keydb": { "gate": "report", "baseline": 1.0, "min_ratio": 0.8 }
    }));
    let measured = BTreeMap::from([
        ("ram/1c/SET/ops/redis".to_string(), m(0.9)),
        ("ram/1c/SET/ops/keydb".to_string(), m(0.1)),
        ("ram/1c/GET/ops/garnet".to_string(), m(2.0)),
    ]);
    let out = evaluate(&baseline, "h", &measured);
    assert!(out.passed(), "{out:?}");
    assert!(out.lines.iter().any(|l| l.contains("NEW")));
}

#[test]
fn evaluate_fails_closed() {
    let cells = json!({
        "ram/1c/SET/ops/redis": { "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.8 },
        "ram/1c/GET/ops/garnet": { "gate": "report", "baseline": 1.0, "min_ratio": 0.8 }
    });
    let baseline = synthetic_baseline(cells);

    // No baseline for this host class.
    let out = evaluate(&baseline, "other-host", &BTreeMap::new());
    assert!(!out.passed() && out.errors[0].contains("other-host"));

    // A ratchet cell that was not measured fails; an unmeasured report cell does not.
    let out = evaluate(&baseline, "h", &BTreeMap::new());
    assert_eq!(out.errors.len(), 1, "{out:?}");
    assert!(out.errors[0].contains("not measured"));
    assert!(out.lines.iter().any(|l| l.contains("UNAVAILABLE")));

    // A non-finite ratio fails.
    let nan = BTreeMap::from([("ram/1c/SET/ops/redis".to_string(), m(f64::NAN))]);
    assert!(!evaluate(&baseline, "h", &nan).errors.is_empty());

    // A regression fails; with a noisy keep it is reported as UNSTABLE instead.
    let low = BTreeMap::from([("ram/1c/SET/ops/redis".to_string(), m(0.5))]);
    let out = evaluate(&baseline, "h", &low);
    assert_eq!(out.regressions.len(), 1);
    let mut noisy = m(0.5);
    noisy.keep_cv = 0.25;
    let out = evaluate(
        &baseline,
        "h",
        &BTreeMap::from([("ram/1c/SET/ops/redis".to_string(), noisy)]),
    );
    assert!(out.regressions.is_empty() && out.unstable.len() == 1 && !out.passed());

    // A broken policy fails everything.
    let mut broken = baseline.clone();
    broken["policy"]["max_cv"] = json!(null);
    assert!(!evaluate(&broken, "h", &low).errors.is_empty());
}

#[test]
fn record_is_raise_only_unless_forced() {
    let baseline = synthetic_baseline(json!({
        "ram/1c/SET/ops/redis": { "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.8 }
    }));
    let key = "ram/1c/SET/ops/redis".to_string();

    let lower = BTreeMap::from([(key.clone(), m(0.7))]);
    let next = record(&baseline, "h", &lower, None, "2026-10-22").unwrap();
    assert_eq!(next["hosts"]["h"]["cells"][&key]["baseline"], json!(1.0));
    assert_eq!(next["hosts"]["h"]["cells"][&key]["min_ratio"], json!(0.8));

    let higher = BTreeMap::from([(key.clone(), m(1.23456))]);
    let next = record(&baseline, "h", &higher, None, "2026-10-22").unwrap();
    assert_eq!(next["hosts"]["h"]["cells"][&key]["baseline"], json!(1.2345));
    assert_eq!(next["hosts"]["h"]["cells"][&key]["min_ratio"], json!(0.8));
    assert_eq!(next["hosts"]["h"]["recorded"], json!("2026-10-22"));
    assert_eq!(next["hosts"]["h"]["cores"], json!([1, 4]));

    let next = record(&baseline, "h", &lower, Some("new host image"), "2026-10-22").unwrap();
    assert_eq!(next["hosts"]["h"]["cells"][&key]["baseline"], json!(0.7));
    assert_eq!(next["hosts"]["h"]["cells"][&key]["min_ratio"], json!(0.56));
    assert_eq!(next["hosts"]["h"]["note"], json!("new host image"));
}

#[test]
fn record_creates_hosts_and_cells_with_their_role() {
    let mut baseline = synthetic_baseline(json!({}));
    baseline["hosts"] = json!({});
    let measured = BTreeMap::from([
        ("tiered/4c/CAS/p99/dragonfly".to_string(), m(2.0)),
        ("tiered/4c/CAS/ops/garnet".to_string(), m(0.5)),
        ("ram/4c/SET/ops/keep-1c".to_string(), m(3.0)),
    ]);
    let next = record(&baseline, "new", &measured, None, "2026-10-22").unwrap();
    assert_eq!(next["hosts"]["new"]["cores"], json!([4]));
    let cells = &next["hosts"]["new"]["cells"];
    assert_eq!(
        cells["tiered/4c/CAS/p99/dragonfly"],
        json!({ "gate": "ratchet", "baseline": 2.0, "min_ratio": 1.2 })
    );
    assert_eq!(cells["tiered/4c/CAS/ops/garnet"]["gate"], json!("report"));
    assert_eq!(cells["ram/4c/SET/ops/keep-1c"]["gate"], json!("report"));
    // A freshly recorded host passes its own measurement.
    assert!(evaluate(&next, "new", &measured).passed());

    let bad = BTreeMap::from([("ram/1c/SET/ops/redis".to_string(), m(f64::INFINITY))]);
    assert!(record(&baseline, "h", &bad, None, "d").is_err());
}

fn report(backend: &str, tier: &str, verified: bool, errors: u64, ops: f64, p99: u64) -> Value {
    json!({
        "schema": REPORT_SCHEMA,
        "backend": backend,
        "mode": { "tier": tier, "verified": verified, "detail": "synthetic" },
        "errors": errors,
        "phases": PHASES.iter().map(|p| json!({
            "phase": p, "ops_per_sec": ops, "p50_us": p99 / 2, "p99_us": p99
        })).collect::<Vec<_>>(),
        "resources": { "cpu_percent": 50.0, "mem_bytes": 1048576 },
    })
}

#[test]
fn check_report_requires_clean_verified_runs() {
    assert!(check_report(
        &report("keep", "tiered", true, 0, 1.0, 1),
        "keep",
        "tiered",
        true
    )
    .is_ok());
    assert!(check_report(&report("keep", "ram", true, 3, 1.0, 1), "keep", "ram", true).is_err());
    assert!(check_report(
        &report("keep", "ram", true, 0, 1.0, 1),
        "keep",
        "tiered",
        true
    )
    .is_err());
    assert!(check_report(
        &report("redis", "ram", true, 0, 1.0, 1),
        "keep",
        "ram",
        true
    )
    .is_err());
    // Durable tier must be proven for gated targets; RAM need not be.
    assert!(check_report(
        &report("dragonfly", "ram", false, 0, 1.0, 1),
        "dragonfly",
        "ram",
        true
    )
    .is_ok());
    assert!(check_report(
        &report("redis", "tiered", false, 0, 1.0, 1),
        "redis",
        "tiered",
        true
    )
    .is_err());
    assert!(check_report(
        &report("garnet", "tiered", false, 0, 1.0, 1),
        "garnet",
        "tiered",
        false
    )
    .is_ok());
    let mut missing = report("keep", "ram", true, 0, 1.0, 1);
    missing["phases"].as_array_mut().unwrap().pop();
    assert!(check_report(&missing, "keep", "ram", true).is_err());
    let mut wrong = report("keep", "ram", true, 0, 1.0, 1);
    wrong["schema"] = json!("other/1");
    assert!(check_report(&wrong, "keep", "ram", true).is_err());
}

#[test]
fn build_measured_takes_median_ratios_and_scaling() {
    let run = |target: &str, cores: u32, ops: &[f64], p99: u64| {
        (
            ("ram".to_string(), cores, target.to_string()),
            ops.iter()
                .map(|o| report(target, "ram", true, 0, *o, p99))
                .collect::<Vec<_>>(),
        )
    };
    let runs: Runs = BTreeMap::from([
        run("keep", 1, &[100.0, 90.0, 110.0], 200),
        run("redis", 1, &[200.0, 210.0, 50.0], 100),
        run("keep", 4, &[300.0, 300.0, 300.0], 100),
        // No keep-less cells: dragonfly at 4c has keep, keydb at 2c does not.
        run("dragonfly", 4, &[600.0], 50),
        run("keydb", 2, &[1.0], 1),
    ]);
    let measured = build_measured(&runs);
    assert_eq!(measured["ram/1c/SET/ops/redis"].ratio, 0.5);
    assert_eq!(measured["ram/1c/SET/p99/redis"].ratio, 0.5);
    assert!(measured["ram/1c/SET/ops/redis"].keep_cv > 0.05);
    assert_eq!(measured["ram/4c/GET/ops/dragonfly"].ratio, 0.5);
    assert_eq!(measured["ram/4c/CAS/ops/keep-1c"].ratio, 3.0);
    assert!(!measured.keys().any(|k| k.contains("keydb")));
    assert!(!measured.keys().any(|k| k.starts_with("tiered")));
}

#[test]
fn ratchet_cells_may_be_demoted_with_a_note_but_never_promoted() {
    let mut baseline = synthetic_baseline(json!({
        "tiered/1c/SET/ops/redis": { "gate": "report", "baseline": 1.0, "min_ratio": 0.8 }
    }));
    assert_eq!(
        validate_baseline(&baseline).len(),
        1,
        "demotion without a note"
    );
    baseline["hosts"]["h"]["note"] = json!("virtualized fsync");
    assert!(validate_baseline(&baseline).is_empty());
    let promoted = synthetic_baseline(json!({
        "ram/1c/SET/ops/garnet": { "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.8 }
    }));
    assert_eq!(validate_baseline(&promoted).len(), 1);
}

#[test]
fn committed_baseline_is_well_formed() {
    let text = std::fs::read_to_string(BASELINE_PATH).expect("read perf-baseline.json");
    let baseline: Value = serde_json::from_str(&text).expect("parse perf-baseline.json");
    let problems = validate_baseline(&baseline);
    assert!(problems.is_empty(), "perf-baseline.json: {problems:#?}");
    // Each recorded host covers the full ratchet matrix, so a gate run on that
    // host can never pass with a ratchet cell silently missing.
    for (host, entry) in baseline["hosts"].as_object().unwrap() {
        let cells = entry["cells"].as_object().unwrap();
        for tier in TIERS {
            for cores in host_cores(entry) {
                for phase in PHASES {
                    for metric in [Metric::Ops, Metric::P99] {
                        for peer in RATCHET_PEERS {
                            // Dragonfly has no fsync-per-write AOF: not run tiered.
                            if peer == "dragonfly" && tier == "tiered" {
                                continue;
                            }
                            let key = cell_key(tier, cores, phase, metric, peer);
                            assert!(cells.contains_key(&key), "{host}: missing {key}");
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Live-runner helpers (keep#43): pure tests only, no Docker, no env writes.
// ---------------------------------------------------------------------------

fn has_pair(args: &[String], key: &str, value: &str) -> bool {
    args.windows(2).any(|w| w[0] == key && w[1] == value)
}

#[test]
fn normalize_arch_maps_docker_names() {
    assert_eq!(normalize_arch("aarch64"), "arm64");
    assert_eq!(normalize_arch("x86_64"), "amd64");
    assert_eq!(normalize_arch("riscv64"), "riscv64");
}

#[test]
fn env_or_uses_default_when_unset() {
    assert_eq!(env_or("KEEP_PERF_TEST_UNSET_VAR", 7u32), 7);
    assert_eq!(env_or("KEEP_PERF_TEST_UNSET_VAR", String::from("a")), "a");
}

#[test]
fn env_list_uses_default_when_unset() {
    assert_eq!(
        env_list("KEEP_PERF_TEST_UNSET_LIST", &["a", "b"]),
        vec!["a".to_string(), "b".to_string()]
    );
}

#[test]
fn server_args_ram_tier() {
    let (port, args) = server_args("redis", "ram", 4).unwrap();
    assert_eq!(port, 16379);
    assert!(has_pair(&args, "--appendonly", "no"));
    assert!(has_pair(&args, "--io-threads", "4"));

    let (port, args) = server_args("keep", "ram", 1).unwrap();
    assert_eq!(port, 7117);
    assert!(args.iter().any(|a| a == "--disable-persistence"));

    assert_eq!(server_args("dragonfly", "ram", 1).unwrap().0, 16380);
    assert_eq!(server_args("keydb", "ram", 1).unwrap().0, 16381);
    assert_eq!(server_args("garnet", "ram", 1).unwrap().0, 16382);
}

#[test]
fn server_args_tiered_tier() {
    let (_, args) = server_args("redis", "tiered", 1).unwrap();
    assert!(has_pair(&args, "--appendfsync", "always"));

    let (_, args) = server_args("keep", "tiered", 1).unwrap();
    assert!(!args.iter().any(|a| a == "--disable-persistence"));

    let (_, args) = server_args("garnet", "tiered", 1).unwrap();
    assert!(args.iter().any(|a| a == "--aof"));
    assert!(args.iter().any(|a| a == "--aof-commit-wait"));
}

#[test]
fn server_args_unknown_or_unsupported_is_none() {
    // Dragonfly has no fsync-per-write AOF, so it has no tiered cell.
    assert!(server_args("dragonfly", "tiered", 1).is_none());
    assert!(server_args("memcached", "ram", 1).is_none());
}

#[test]
fn problems_split_fatal_from_report_only() {
    let mut p = Problems::default();
    p.fail("keep", "k".into());
    p.fail("redis", "r".into());
    p.fail("garnet", "g".into());
    assert_eq!(p.fatal, vec!["k".to_string(), "r".to_string()]);
    assert_eq!(p.unavailable, vec!["g".to_string()]);
}

#[test]
fn trial_order_is_round_robin() {
    assert_eq!(
        trial_order(3, 2),
        vec![(0, 0), (0, 1), (0, 2), (1, 2), (1, 1), (1, 0)]
    );
}

#[test]
fn trial_order_handles_empty_and_single() {
    assert!(trial_order(0, 7).is_empty());
    assert!(trial_order(4, 0).is_empty());
    assert_eq!(trial_order(1, 3), vec![(0, 0), (1, 0), (2, 0)]);
}

#[test]
fn trial_order_gives_each_target_every_trial() {
    let order = trial_order(5, 7);
    assert_eq!(order.len(), 35);
    for t in 0..5 {
        let mut trials: Vec<usize> = order
            .iter()
            .filter(|(_, target)| *target == t)
            .map(|(trial, _)| *trial)
            .collect();
        trials.sort_unstable();
        assert_eq!(trials, (0..7).collect::<Vec<usize>>(), "target {t}");
    }
}

#[test]
fn evaluate_lists_failed_cells() {
    let baseline = synthetic_baseline(json!({
        "ram/1c/CAS/ops/dragonfly": { "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.8 },
        "ram/1c/SET/ops/redis": { "gate": "ratchet", "baseline": 1.0, "min_ratio": 0.8 }
    }));
    let measured = BTreeMap::from([
        ("ram/1c/CAS/ops/dragonfly".to_string(), m(0.5)),
        ("ram/1c/SET/ops/redis".to_string(), m(0.9)),
    ]);
    let out = evaluate(&baseline, "h", &measured);
    assert_eq!(out.failed, vec!["ram/1c/CAS/ops/dragonfly".to_string()]);
    assert_eq!(out.regressions.len(), 1);

    // A noisy keep turns the same failure into UNSTABLE; the cell is still failed.
    let mut noisy = m(0.5);
    noisy.keep_cv = 0.25;
    let measured = BTreeMap::from([
        ("ram/1c/CAS/ops/dragonfly".to_string(), noisy),
        ("ram/1c/SET/ops/redis".to_string(), m(0.9)),
    ]);
    let out = evaluate(&baseline, "h", &measured);
    assert_eq!(out.failed, vec!["ram/1c/CAS/ops/dragonfly".to_string()]);
    assert!(out.regressions.is_empty() && out.unstable.len() == 1);

    let measured = BTreeMap::from([
        ("ram/1c/CAS/ops/dragonfly".to_string(), m(0.9)),
        ("ram/1c/SET/ops/redis".to_string(), m(0.9)),
    ]);
    assert!(evaluate(&baseline, "h", &measured).failed.is_empty());
}

#[test]
fn retry_plan_groups_failed_cells_by_tier_and_cores() {
    let failed: Vec<String> = [
        "ram/1c/CAS/ops/dragonfly",
        "ram/1c/GET/p99/dragonfly",
        "ram/1c/SET/ops/redis",
        "tiered/4c/CAS/ops/redis",
        "ram/4c/CAS/ops/keep-1c",
        "garbage",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let plan = retry_plan(&failed);
    assert_eq!(plan.len(), 2, "{plan:?}");
    let ram_1c: BTreeSet<String> = ["keep", "dragonfly", "redis"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let tiered_4c: BTreeSet<String> = ["keep", "redis"].iter().map(|s| s.to_string()).collect();
    assert_eq!(plan[&("ram".to_string(), 1)], ram_1c);
    assert_eq!(plan[&("tiered".to_string(), 4)], tiered_4c);
    assert!(retry_plan(&[]).is_empty());
}

#[test]
fn merge_runs_appends_reports_per_key() {
    let rep = || report("keep", "ram", true, 0, 1.0, 1);
    let keep_key = ("ram".to_string(), 1, "keep".to_string());
    let peer_key = ("ram".to_string(), 1, "dragonfly".to_string());
    let mut base: Runs = BTreeMap::from([(keep_key.clone(), vec![rep(), rep()])]);
    let extra: Runs = BTreeMap::from([
        (keep_key.clone(), vec![rep(), rep(), rep()]),
        (peer_key.clone(), vec![rep()]),
    ]);
    merge_runs(&mut base, extra);
    assert_eq!(base.len(), 2);
    assert_eq!(base[&keep_key].len(), 5);
    assert_eq!(base[&peer_key].len(), 1);
}

/// `n` identical trial reports of `target` at `ops` ops/s on the ram tier, 1 core.
fn ram_trials(target: &str, ops: f64, n: usize) -> Vec<Value> {
    (0..n)
        .map(|_| report(target, "ram", true, 0, ops, 100))
        .collect()
}

fn ram_1c_runs(keep: Vec<Value>, dragonfly: Vec<Value>) -> Runs {
    BTreeMap::from([
        (("ram".to_string(), 1, "keep".to_string()), keep),
        (("ram".to_string(), 1, "dragonfly".to_string()), dragonfly),
    ])
}

#[test]
fn retry_pools_trials_and_noise_passes() {
    let key = "ram/1c/CAS/ops/dragonfly";
    let baseline = synthetic_baseline(json!({
        key: { "gate": "ratchet", "baseline": 0.44, "min_ratio": 0.35 }
    }));
    // First pass: keep is slow on this runner (17000 vs 50000 ops/s, ratio 0.34).
    let mut runs = ram_1c_runs(
        ram_trials("keep", 17000.0, 7),
        ram_trials("dragonfly", 50000.0, 7),
    );
    let out = evaluate(&baseline, "h", &build_measured(&runs));
    assert_eq!(out.failed, vec![key.to_string()], "{out:?}");

    // Retry: keep is at 25000 ops/s. The pooled median is (17000 + 25000) / 2 = 21000.
    merge_runs(
        &mut runs,
        ram_1c_runs(
            ram_trials("keep", 25000.0, 7),
            ram_trials("dragonfly", 50000.0, 7),
        ),
    );
    let measured = build_measured(&runs);
    assert!((measured[key].ratio - 0.42).abs() < 1e-9, "{measured:?}");
    let out = evaluate(&baseline, "h", &measured);
    assert!(out.passed(), "{out:?}");
    assert!(out.failed.is_empty(), "{out:?}");
}

#[test]
fn retry_keeps_a_real_regression_failing() {
    let key = "ram/1c/CAS/ops/dragonfly";
    let baseline = synthetic_baseline(json!({
        key: { "gate": "ratchet", "baseline": 0.44, "min_ratio": 0.35 }
    }));
    let mut runs = ram_1c_runs(
        ram_trials("keep", 17000.0, 7),
        ram_trials("dragonfly", 50000.0, 7),
    );
    merge_runs(
        &mut runs,
        ram_1c_runs(
            ram_trials("keep", 17000.0, 7),
            ram_trials("dragonfly", 50000.0, 7),
        ),
    );
    let out = evaluate(&baseline, "h", &build_measured(&runs));
    assert!(!out.passed(), "{out:?}");
    assert_eq!(out.failed, vec![key.to_string()], "{out:?}");
}

// ===========================================================================
// Live gate (Docker)
// ===========================================================================

fn env_or<T: FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn env_list(key: &str, default: &[&str]) -> Vec<String> {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => v.split(',').map(|s| s.trim().to_string()).collect(),
        _ => default.iter().map(|s| s.to_string()).collect(),
    }
}

fn docker<S: AsRef<str>>(args: &[S]) -> Result<String, String> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    let out = Command::new("docker")
        .args(&args)
        .output()
        .map_err(|e| format!("docker: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!(
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Samples the server container with `docker stats` on a thread while a load runs.
struct Sampler {
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<Vec<(f64, u64)>>,
}

impl Sampler {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut samples = Vec::new();
            loop {
                let stats = docker(&[
                    "stats",
                    "--no-stream",
                    "--format",
                    "{{.CPUPerc}}|{{.MemUsage}}",
                    SERVER_NAME,
                ]);
                if let Some(s) = stats.ok().and_then(|out| parse_stats_line(&out)) {
                    samples.push(s);
                }
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            samples
        });
        Sampler { stop, handle }
    }

    /// Stops the sampler. The mean CPU and the maximum memory of its samples.
    fn finish(self) -> Option<Value> {
        self.stop.store(true, Ordering::Relaxed);
        let samples = self.handle.join().ok()?;
        if samples.is_empty() {
            return None;
        }
        let cpu_sum: f64 = samples.iter().map(|s| s.0).sum();
        let mem_max = samples.iter().map(|s| s.1).max()?;
        Some(json!({
            "cpu_percent": cpu_sum / samples.len() as f64,
            "mem_bytes": mem_max,
            "samples": samples.len(),
        }))
    }
}

fn normalize_arch(arch: &str) -> &str {
    match arch {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    }
}

struct Host {
    class: String,
    arch: String,
    ncpu: u32,
}

fn host() -> Result<Host, String> {
    let info = docker(&[
        "info",
        "--format",
        "{{.Architecture}}|{{.NCPU}}|{{.OperatingSystem}}",
    ])?;
    let mut parts = info.splitn(3, '|');
    let arch = normalize_arch(parts.next().unwrap_or("")).to_string();
    let ncpu: u32 = parts
        .next()
        .and_then(|n| n.parse().ok())
        .ok_or("docker info: no NCPU")?;
    let os = parts.next().unwrap_or("");
    let runtime = if os.contains("OrbStack") {
        "orbstack"
    } else if os.contains("Docker Desktop") {
        "docker-desktop"
    } else {
        "docker"
    };
    let host_os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let class = std::env::var("KEEP_PERF_HOST_CLASS")
        .unwrap_or_else(|_| format!("{host_os}-{}-{runtime}-{ncpu}c", std::env::consts::ARCH));
    Ok(Host { class, arch, ncpu })
}

/// Pulls `image` if absent and refuses one built for another architecture
/// (an emulated server would gate on QEMU, not on the server).
fn ensure_image(image: &str, arch: &str) -> Result<String, String> {
    let inspect = |img: &str| {
        docker(&[
            "image",
            "inspect",
            "--format",
            "{{.Architecture}} {{.Id}}",
            img,
        ])
    };
    let found = match inspect(image) {
        Ok(found) => found,
        Err(_) => {
            docker(&["pull", "--quiet", image])?;
            inspect(image)?
        }
    };
    let (image_arch, id) = found.split_once(' ').unwrap_or((&found, ""));
    if normalize_arch(image_arch) != arch {
        return Err(format!(
            "{image} is {image_arch}, host is {arch} (emulated)"
        ));
    }
    Ok(id.chars().take(19).collect())
}

/// The server container's args for `target`, or `None` when the target does
/// not run at this tier.
fn server_args(target: &str, tier: &str, cores: u32) -> Option<(u16, Vec<String>)> {
    let durable = tier == "tiered";
    let n = cores.to_string();
    let aof: &[&str] = if durable {
        &["--appendonly", "yes", "--appendfsync", "always"]
    } else {
        &["--appendonly", "no"]
    };
    let (port, args): (u16, Vec<&str>) = match target {
        // Durable-before-ack group commit (the default) vs RAM-only.
        "keep" => {
            let mut a = vec![
                "keep",
                "--host",
                "0.0.0.0",
                "--port",
                "7117",
                "--log-level",
                "warn",
                "--worker-threads",
                &n,
                "--data-dir",
                "/home/keep/data",
            ];
            if !durable {
                a.push("--disable-persistence");
            }
            (7117, a)
        }
        "redis" => {
            let mut a = vec![
                "redis-server",
                "--port",
                "16379",
                "--protected-mode",
                "no",
                "--save",
                "",
                "--io-threads",
                &n,
            ];
            a.extend_from_slice(aof);
            (16379, a)
        }
        "keydb" => {
            let mut a = vec![
                "keydb-server",
                "--port",
                "16381",
                "--protected-mode",
                "no",
                "--save",
                "",
                "--server-threads",
                &n,
            ];
            a.extend_from_slice(aof);
            (16381, a)
        }
        // Dragonfly has no fsync-per-write AOF, so it has no tiered cell.
        "dragonfly" if durable => return None,
        "dragonfly" => (
            16380,
            vec![
                "dragonfly",
                "--logtostderr",
                "--port",
                "16380",
                "--proactor_threads",
                &n,
                "--dbfilename",
                "",
            ],
        ),
        "garnet" => {
            let mut a = vec!["--port", "16382", "--bind", "0.0.0.0", "--lua"];
            if durable {
                a.extend_from_slice(&[
                    "--aof",
                    "--aof-commit-freq",
                    "0",
                    "--aof-commit-wait",
                    "--checkpointdir",
                    "/data",
                ]);
            }
            (16382, a)
        }
        _ => return None,
    };
    Some((port, args.into_iter().map(str::to_string).collect()))
}

/// Removes the server container (and its anonymous data volume) on drop.
struct Server;

impl Server {
    fn start(net: &str, cpus: &str, image: &str, args: &[String]) -> Result<Self, String> {
        let _ = docker(&["rm", "-f", "-v", SERVER_NAME]);
        let mut run: Vec<String> = [
            "run",
            "-d",
            "--name",
            SERVER_NAME,
            "--network",
            net,
            "--cpuset-cpus",
            cpus,
            "--ulimit",
            "nofile=65536:65536",
            // Every server's data dir is a fresh anonymous volume (not overlayfs).
            "-v",
            "/data",
            "-v",
            "/home/keep",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        run.push(image.to_string());
        run.extend(args.iter().cloned());
        docker(&run)?;
        Ok(Self)
    }
    fn logs() -> String {
        docker(&["logs", "--tail", "15", SERVER_NAME]).unwrap_or_default()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = docker(&["rm", "-f", "-v", SERVER_NAME]);
    }
}

struct Load<'a> {
    net: &'a str,
    cpus: String,
    image: &'a str,
    addr_host: &'a str,
    ops: usize,
    warmup: usize,
    concurrency: usize,
}

impl Load<'_> {
    fn run(&self, target: &str, tier: &str, port: u16, label: &str) -> Result<Value, String> {
        let keep_url = format!("http://{}:{port}", self.addr_host);
        let addr = format!("redis://{}:{port}", self.addr_host);
        let args = [
            "run",
            "--rm",
            "--network",
            self.net,
            "--cpuset-cpus",
            &self.cpus,
            self.image,
            "bench_compare",
            "--backend",
            target,
            "--keep-url",
            &keep_url,
            "--addr",
            &addr,
            "--tier",
            tier,
            "--phases",
            "set,get,cas",
            "--format",
            "json",
            "--wait-ready-secs",
            "60",
            "--ops",
            &self.ops.to_string(),
            "--warmup-ops",
            &self.warmup.to_string(),
            "--concurrency",
            &self.concurrency.to_string(),
            "--label",
            label,
        ];
        let out = docker(&args)?;
        let line = out
            .lines()
            .rev()
            .find(|l| l.starts_with('{'))
            .ok_or_else(|| format!("{target}: bench_compare printed no JSON report: {out}"))?;
        serde_json::from_str(line).map_err(|e| format!("{target}: bad report: {e}"))
    }
}

/// Round-robin order of (trial, target index): every target runs trial 0,
/// then every target runs trial 1, and so on. Odd trials walk the targets
/// in reverse, so no target is always measured first in a round.
fn trial_order(targets: usize, trials: usize) -> Vec<(usize, usize)> {
    let mut order = Vec::with_capacity(targets * trials);
    for trial in 0..trials {
        if trial % 2 == 0 {
            order.extend((0..targets).map(|t| (trial, t)));
        } else {
            order.extend((0..targets).rev().map(|t| (trial, t)));
        }
    }
    order
}

/// Fatal problems (keep or a ratchet peer cannot be measured) vs report-only
/// peers that are simply shown UNAVAILABLE.
#[derive(Default)]
struct Problems {
    fatal: Vec<String>,
    unavailable: Vec<String>,
}

impl Problems {
    fn fail(&mut self, target: &str, msg: String) {
        if target != "keep" && role_for(target) == "report" {
            self.unavailable.push(msg);
        } else {
            self.fatal.push(msg);
        }
    }
}

fn today() -> String {
    Command::new("date")
        .arg("+%F")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

const REPO_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

#[test]
fn vat_toml_runs_the_ignored_gate() {
    let vat = std::fs::read_to_string(format!("{REPO_ROOT}/vat.toml")).expect("read vat.toml");
    assert!(vat.contains(r#"id = "perf-gate-competitors""#), "no runner");
    assert!(
        vat.contains("competitive_perf_gate"),
        "runner misses the gate"
    );
    assert!(
        vat.contains("-- --ignored --exact"),
        "runner must run the ignored test"
    );
}

#[test]
fn dockerfile_bench_documents_the_gate_image() {
    let df = std::fs::read_to_string(format!("{REPO_ROOT}/Dockerfile.bench"))
        .expect("read Dockerfile.bench");
    assert!(df.contains("-t keep-bench:gate"), "image tag missing");
    assert!(df.contains("KeyDB"), "competitor list missing");
}

/// What a measuring pass needs: the host, the pinned images and the network.
struct Rig<'a> {
    host: &'a Host,
    images: &'a BTreeMap<String, String>,
    keep_image: &'a str,
    net: &'a str,
    addr_host: &'a str,
}

/// Measures every usable target of `tiers` x `cores`, `trials` times each.
fn measure_runs(
    rig: &Rig<'_>,
    problems: &mut Problems,
    tiers: &[String],
    cores: &[u32],
    targets: &[String],
    trials: usize,
) -> Runs {
    let mut runs: Runs = BTreeMap::new();
    for tier in tiers {
        let ops: usize = if tier == "tiered" {
            env_or("KEEP_PERF_TIERED_OPS", 40_000)
        } else {
            env_or("KEEP_PERF_OPS", 200_000)
        };
        for &c in cores {
            assert!(
                rig.host.ncpu >= c + 2,
                "{c}-core server needs >= {} CPUs for a disjoint load generator",
                c + 2
            );
            let server_cpus = format!("0-{}", c - 1);
            let load = Load {
                net: rig.net,
                cpus: format!("{c}-{}", rig.host.ncpu - 1),
                image: rig.keep_image,
                addr_host: rig.addr_host,
                ops,
                warmup: ops / 10,
                concurrency: env_or("KEEP_PERF_CONCURRENCY", 50),
            };
            // Step A: the usable targets of this tier and core count.
            let mut plan: Vec<(&String, &String, u16, Vec<String>, bool)> = Vec::new();
            for target in targets {
                let Some(image) = rig.images.get(target) else {
                    continue;
                };
                let Some((port, args)) = server_args(target, tier, c) else {
                    continue;
                };
                let gated = role_for(target) == "ratchet" || target == "keep";
                plan.push((target, image, port, args, gated));
            }
            // Step B: interleave the trials, so every target sees the same
            // runner speed within each round. A fresh server for each trial.
            let mut reports: Vec<Vec<Value>> = vec![Vec::new(); plan.len()];
            let mut dead = vec![false; plan.len()];
            for (trial, i) in trial_order(plan.len(), trials) {
                if dead[i] {
                    continue;
                }
                let (target, image, port, args, gated) = &plan[i];
                let server = match Server::start(rig.net, &server_cpus, image, args) {
                    Ok(s) => s,
                    Err(e) => {
                        problems.fail(target, format!("{target} {tier} {c}c: {e}"));
                        dead[i] = true;
                        reports[i].clear();
                        continue;
                    }
                };
                let label = format!("{}:{tier}:{c}c:{target}:{trial}", rig.host.class);
                let sampler = Sampler::start();
                let result = load
                    .run(target, tier, *port, &label)
                    .and_then(|r| check_report(&r, target, tier, *gated).map(|()| r));
                let resources = sampler.finish();
                match result {
                    Ok(mut r) => {
                        if let Some(res) = resources {
                            r["resources"] = res;
                        }
                        reports[i].push(r);
                    }
                    Err(e) => {
                        let logs = Server::logs();
                        problems.fail(target, format!("{tier} {c}c: {e}\n{logs}"));
                        dead[i] = true;
                        reports[i].clear();
                    }
                }
                drop(server);
            }
            // Step C: one summary line and one run set per usable target.
            for (i, (target, ..)) in plan.iter().enumerate() {
                if dead[i] || reports[i].is_empty() {
                    continue;
                }
                let reports = std::mem::take(&mut reports[i]);
                let summary: Vec<String> = PHASES
                    .iter()
                    .map(|p| {
                        let ops = values(&reports, p, Metric::Ops).unwrap_or_default();
                        format!("{p} {:.0}/s", median(&ops))
                    })
                    .collect();
                println!("  {tier:<6} {c}c {target:<10} {}", summary.join("  "));
                runs.insert((tier.clone(), c, (*target).clone()), reports);
            }
        }
    }
    runs
}

/// Prints the verdict table header and the given lines.
fn print_table(lines: &[String]) {
    println!(
        "\n{:<34} {:>8} {:>8}  verdict",
        "cell (higher = keep better)", "ratio", "min"
    );
    for line in lines {
        println!("{line}");
    }
}

#[test]
#[ignore = "release-only: needs Docker, the keep-bench:gate image, and ~20 min"]
fn competitive_perf_gate() {
    let text = std::fs::read_to_string(BASELINE_PATH).expect("read perf-baseline.json");
    let baseline: Value = serde_json::from_str(&text).expect("parse perf-baseline.json");
    let problems = validate_baseline(&baseline);
    assert!(problems.is_empty(), "perf-baseline.json: {problems:#?}");

    let record_mode = std::env::var("KEEP_PERF_RECORD")
        .ok()
        .filter(|v| !v.is_empty());
    let force_note = match record_mode.as_deref() {
        Some("force") => Some(
            std::env::var("KEEP_PERF_NOTE")
                .ok()
                .filter(|n| !n.trim().is_empty())
                .expect("KEEP_PERF_RECORD=force requires KEEP_PERF_NOTE explaining the reset"),
        ),
        _ => None,
    };
    let host = host().unwrap_or_else(|e| panic!("docker is required: {e}"));
    let keep_image = std::env::var("KEEP_PERF_IMAGE").unwrap_or_else(|_| "keep-bench:gate".into());
    let net = std::env::var("KEEP_PERF_NETWORK").unwrap_or_else(|_| "keep-perf-gate".into());
    let addr_host = if net == "host" {
        "127.0.0.1"
    } else {
        SERVER_NAME
    };
    let trials: usize = env_or("KEEP_PERF_TRIALS", 3);
    let tiers = env_list("KEEP_PERF_TIERS", &TIERS);
    // Default to the core counts this host class was recorded at.
    let default_cores: Vec<String> = match baseline["hosts"].get(&host.class) {
        Some(entry) => host_cores(entry).iter().map(u32::to_string).collect(),
        None => CORES.iter().map(u32::to_string).collect(),
    };
    let default_cores: Vec<&str> = default_cores.iter().map(String::as_str).collect();
    let cores: Vec<u32> = env_list("KEEP_PERF_CORES", &default_cores)
        .iter()
        .map(|c| c.parse().expect("KEEP_PERF_CORES"))
        .collect();
    let targets = env_list("KEEP_PERF_TARGETS", &TARGETS);
    assert!(targets.iter().any(|t| t == "keep"), "keep must be measured");

    let mut problems = Problems::default();

    println!("\n== competitive perf gate: host class {} ==", host.class);
    let mut images = BTreeMap::new();
    for target in &targets {
        let image = if target == "keep" {
            keep_image.clone()
        } else {
            match baseline["images"][target.as_str()].as_str() {
                Some(i) => i.to_string(),
                None => {
                    problems.fail(target, format!("{target}: no pinned image"));
                    continue;
                }
            }
        };
        match ensure_image(&image, &host.arch) {
            Ok(id) => {
                println!("  {target:<10} {image} ({id})");
                images.insert(target.clone(), image);
            }
            Err(e) => problems.fail(target, format!("{target}: {e}")),
        }
    }
    assert!(
        problems.fatal.is_empty(),
        "competitive perf gate cannot run: {:#?}",
        problems.fatal
    );
    if net != "host" && docker(&["network", "inspect", &net]).is_err() {
        docker(&["network", "create", &net]).expect("create docker network");
    }

    let rig = Rig {
        host: &host,
        images: &images,
        keep_image: &keep_image,
        net: &net,
        addr_host,
    };
    let mut runs = measure_runs(&rig, &mut problems, &tiers, &cores, &targets, trials);

    // One retry of the failed ratchet cells, with more trials, judged on the
    // pooled trials. Never in record mode, never on errors (fail closed).
    let mut measured = build_measured(&runs);
    let mut outcome = evaluate(&baseline, &host.class, &measured);
    let retry_trials: usize = env_or("KEEP_PERF_RETRY_TRIALS", DEFAULT_RETRY_TRIALS);
    if record_mode.is_none()
        && retry_trials > 0
        && outcome.errors.is_empty()
        && !outcome.failed.is_empty()
    {
        println!(
            "\nfirst pass: {} cell(s) below threshold",
            outcome.failed.len()
        );
        print_table(&outcome.lines);
        for ((tier, c), peers) in retry_plan(&outcome.failed) {
            let wanted: Vec<String> = targets
                .iter()
                .filter(|t| peers.contains(*t))
                .cloned()
                .collect();
            println!("retry: {tier} {c}c {wanted:?}, {retry_trials} more trials");
            let extra = measure_runs(
                &rig,
                &mut problems,
                std::slice::from_ref(&tier),
                &[c],
                &wanted,
                retry_trials,
            );
            merge_runs(&mut runs, extra);
        }
        measured = build_measured(&runs);
        outcome = evaluate(&baseline, &host.class, &measured);
        println!("\nafter retry: the median is taken over the first trials and the retry trials");
    }
    if net != "host" {
        let _ = docker(&["network", "rm", &net]);
    }

    print_table(&outcome.lines);
    for u in &problems.unavailable {
        println!("UNAVAILABLE (report-only): {u}");
    }
    assert!(
        problems.fatal.is_empty(),
        "competitive perf gate could not measure: {:#?}",
        problems.fatal
    );

    // The absolute report: p50, p99, throughput and server CPU and memory per cell.
    let published = published_report(&runs, &host.class);
    let report_path = std::path::PathBuf::from(
        std::env::var("KEEP_PERF_REPORT").unwrap_or_else(|_| REPORT_PATH_DEFAULT.to_string()),
    );
    if let Some(dir) = report_path.parent() {
        std::fs::create_dir_all(dir).expect("create the perf report directory");
    }
    let json_text = serde_json::to_string_pretty(&published).expect("serialize perf report") + "\n";
    std::fs::write(&report_path, json_text).expect("write the perf report");
    let markdown = published_markdown(&published);
    std::fs::write(report_path.with_extension("md"), &markdown).expect("write the perf report");
    println!("PERF REPORT: {}", report_path.display());
    print!("{markdown}");
    let mut missing = Vec::new();
    for (target, message) in published_problems(&published) {
        if target == "keep" || role_for(&target) == "ratchet" {
            missing.push(message);
        } else {
            println!("UNAVAILABLE (report-only): {message}");
        }
    }
    assert!(missing.is_empty(), "perf report lacks fields: {missing:#?}");

    if record_mode.is_some() {
        let next = record(
            &baseline,
            &host.class,
            &measured,
            force_note.as_deref(),
            &today(),
        )
        .unwrap_or_else(|e| panic!("record baseline: {e}"));
        let problems = validate_baseline(&next);
        assert!(
            problems.is_empty(),
            "recorded baseline invalid: {problems:#?}"
        );
        std::fs::write(
            BASELINE_PATH,
            serde_json::to_string_pretty(&next).unwrap() + "\n",
        )
        .expect("write perf-baseline.json");
        println!("\nRECORDED baseline for host class {}", host.class);
        return;
    }
    for e in &outcome.errors {
        println!("ERROR: {e}");
    }
    for r in &outcome.regressions {
        println!("REGRESSION: {r}");
    }
    for u in &outcome.unstable {
        println!("UNSTABLE (rerun first): {u}");
    }
    assert!(
        outcome.passed(),
        "competitive perf gate FAILED: {} error(s), {} regression(s), {} unstable",
        outcome.errors.len(),
        outcome.regressions.len(),
        outcome.unstable.len()
    );
    println!("\nGATE PASSED");
}
