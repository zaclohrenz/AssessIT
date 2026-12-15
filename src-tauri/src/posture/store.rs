//! SQLite output. The schema is written out in posture/docs/DATABASE.md; keep the two in step.
//!
//! Every run appends one row to `runs` and its children. Nothing is overwritten, so runs can be compared
//! over time with plain SQL. This is the only place the posture code writes to a database, and it only
//! ever writes the scan it just ran. The reader in mod.rs opens files read-only.

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::path::Path;

use super::catalog::{self, CoverageRow};
use super::engine::{Check, CheckRow, Finding};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS runs (
  run_id INTEGER PRIMARY KEY AUTOINCREMENT,
  package TEXT NOT NULL,
  mode TEXT NOT NULL,
  commit_hash TEXT,
  started_utc TEXT NOT NULL,
  finished_utc TEXT NOT NULL,
  finding_count INTEGER NOT NULL,
  error_count INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS checks (
  check_id TEXT PRIMARY KEY,
  provider TEXT NOT NULL,
  scope TEXT NOT NULL,
  priority TEXT NOT NULL,
  title TEXT NOT NULL,
  origin TEXT,
  doc_url TEXT,
  controls TEXT,
  module TEXT NOT NULL,
  function TEXT NOT NULL,
  line INTEGER,
  description TEXT
);
CREATE TABLE IF NOT EXISTS controls (
  framework TEXT NOT NULL,
  version TEXT NOT NULL,
  control_id TEXT NOT NULL,
  level INTEGER NOT NULL,
  title TEXT,
  PRIMARY KEY (framework, version, control_id)
);
CREATE TABLE IF NOT EXISTS check_controls (
  check_id TEXT NOT NULL REFERENCES checks(check_id),
  framework TEXT NOT NULL,
  version TEXT NOT NULL,
  control_id TEXT NOT NULL,
  PRIMARY KEY (check_id, framework, version, control_id)
);
CREATE TABLE IF NOT EXISTS check_runs (
  run_id INTEGER NOT NULL REFERENCES runs(run_id),
  check_id TEXT NOT NULL,
  scope TEXT NOT NULL,
  outcome TEXT NOT NULL,
  finding_count INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS findings (
  run_id INTEGER NOT NULL REFERENCES runs(run_id),
  check_id TEXT NOT NULL,
  provider TEXT,
  priority TEXT,
  resource TEXT,
  evidence TEXT,
  command TEXT,
  source_url TEXT,
  controls TEXT
);
CREATE TABLE IF NOT EXISTS coverage (
  run_id INTEGER NOT NULL REFERENCES runs(run_id),
  framework TEXT NOT NULL,
  version TEXT NOT NULL,
  control_id TEXT NOT NULL,
  check_ids TEXT
);
CREATE TABLE IF NOT EXISTS errors (
  run_id INTEGER NOT NULL REFERENCES runs(run_id),
  label TEXT NOT NULL,
  message TEXT
);
CREATE TABLE IF NOT EXISTS requests (
  run_id INTEGER NOT NULL REFERENCES runs(run_id),
  method TEXT NOT NULL,
  url TEXT NOT NULL,
  status TEXT NOT NULL
);
";

pub struct RunData<'a> {
    pub package: &'a str,
    pub mode: &'a str,
    pub git_ref: &'a str,
    pub started: DateTime<Utc>,
    pub finished: DateTime<Utc>,
    pub findings: &'a [Finding],
    pub errors: &'a BTreeMap<String, String>,
    pub check_rows: &'a [CheckRow],
    pub coverage: &'a [CoverageRow],
    pub checks: &'a [&'static Check],
    pub requests: &'a [(String, String, String)],
}

fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, false)
}

pub fn record_run(path: &Path, d: &RunData) -> rusqlite::Result<i64> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut conn = Connection::open(path)?;
    // Version 2 dropped the bundled benchmark catalog; the tables it filled are rebuilt from the checks.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 2 {
        conn.execute_batch("DROP TABLE IF EXISTS controls; DROP TABLE IF EXISTS coverage; DROP TABLE IF EXISTS check_controls; DROP TABLE IF EXISTS checks; PRAGMA user_version = 2;")?;
    }
    conn.execute_batch(SCHEMA)?;
    let tx = conn.transaction()?;
    for c in d.checks {
        // The module is the Rust file; "function" is the check's id-named entry point.
        tx.execute(
            "INSERT OR REPLACE INTO checks VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
            params![c.id, c.provider, c.scope, catalog::priority_for(c), c.title, c.origin, c.doc, catalog::controls_for(c), c.file, c.id, c.line, c.description],
        )?;
        for ctl in c.refs {
            tx.execute(
                "INSERT OR REPLACE INTO check_controls VALUES (?,?,?,?)",
                params![c.id, ctl.framework, ctl.version, ctl.id],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO controls VALUES (?,?,?,?,?)",
                params![ctl.framework, ctl.version, ctl.id, ctl.level, ctl.title],
            )?;
        }
    }
    tx.execute(
        "INSERT INTO runs (package, mode, commit_hash, started_utc, finished_utc, finding_count, error_count) VALUES (?,?,?,?,?,?,?)",
        params![d.package, d.mode, d.git_ref, stamp(d.started), stamp(d.finished), d.findings.len() as i64, d.errors.len() as i64],
    )?;
    let run_id = tx.last_insert_rowid();
    for f in d.findings {
        tx.execute(
            "INSERT INTO findings VALUES (?,?,?,?,?,?,?,?,?)",
            params![run_id, f.native_id, f.provider, f.priority, f.resource, f.evidence, f.command, f.source_url, f.controls],
        )?;
    }
    for r in d.check_rows {
        tx.execute("INSERT INTO check_runs VALUES (?,?,?,?,?)", params![run_id, r.check_id, r.scope, r.outcome, r.finding_count as i64])?;
    }
    for r in d.coverage {
        tx.execute("INSERT INTO coverage VALUES (?,?,?,?,?)", params![run_id, r.framework, r.version, r.control_id, r.check_ids])?;
    }
    for (label, message) in d.errors {
        tx.execute("INSERT INTO errors VALUES (?,?,?)", params![run_id, label, message])?;
    }
    for (method, url, status) in d.requests {
        tx.execute("INSERT INTO requests VALUES (?,?,?,?)", params![run_id, method, url, status])?;
    }
    tx.commit()?;
    Ok(run_id)
}
