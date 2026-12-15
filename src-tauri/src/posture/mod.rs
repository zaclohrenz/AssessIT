//! Cloud posture.
//!
//! Two jobs. (1) Run a scan: google.rs, microsoft.rs and aws.rs each declare the requests they can send and
//! the checks they run, and engine.rs sends only those. Each request line is passed to the page as it
//! happens. (2) Read a posture.db (schema: posture/docs/DATABASE.md) back for the page. The reader opens the
//! file read-only and every statement is a fixed SELECT, so it cannot write.
//!
//! As in export.rs, the frontend never names a file or a command. It picks a provider from a fixed list;
//! the output folder and everything the scan may request are decided in Rust.

pub mod auth;
pub mod aws;
pub mod azure;
pub mod catalog;
#[cfg(test)]
mod docs;
pub mod engine;
pub mod google;
pub mod microsoft;
pub mod report;
pub mod store;

#[cfg(test)]
mod tests;


use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};


/// Each package (checks.google, checks.entra) has its own runs, so "latest" is per package.
/// A plain MAX(run_id) would show only whichever package ran last.
const LATEST: &str = "(SELECT MAX(run_id) FROM runs GROUP BY package)";

#[derive(Serialize)]
pub struct Run {
    run_id: i64,
    package: String,
    mode: String,
    commit_hash: Option<String>,
    started_utc: String,
}

#[derive(Serialize, Clone)]
pub struct Finding {
    check_id: String,
    title: String,
    provider: String,
    priority: String,
    resource: Option<String>,
    evidence: Option<String>,
    command: Option<String>,
    source_url: Option<String>,
    /// The vendor's own page on how to fix it.
    fix_url: Option<String>,
}

#[derive(Serialize)]
pub struct Control {
    check_id: String,
    framework: String,
    version: String,
    control_id: String,
}

#[derive(Serialize, Clone)]
pub struct Coverage {
    framework: String,
    version: String,
    /// How many CIS controls the latest scan's checks refer to.
    checked: i64,
}

#[derive(Serialize)]
pub struct PostureData {
    path: String,
    runs: Vec<Run>,
    findings: Vec<Finding>,
    controls: Vec<Control>,
    coverage: Vec<Coverage>,
    /// Reads that failed in the latest scans. Anything here means the findings may be incomplete.
    errors: Vec<ReadError>,
    /// The ranked report the page draws and the PDF is made from (built here, in Rust).
    report: Option<report::Report>,
}

#[derive(Serialize, Clone)]
pub struct ReadError {
    label: String,
    message: String,
}

fn load(path: &std::path::Path) -> rusqlite::Result<PostureData> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.execute_batch("PRAGMA query_only = ON")?;

    let runs = db
        .prepare(&format!(
            "SELECT run_id, package, mode, commit_hash, started_utc FROM runs WHERE run_id IN {LATEST} ORDER BY package"
        ))?
        .query_map([], |r| {
            Ok(Run { run_id: r.get(0)?, package: r.get(1)?, mode: r.get(2)?, commit_hash: r.get(3)?, started_utc: r.get(4)? })
        })?
        .collect::<Result<_, _>>()?;

    let findings = db
        .prepare(&format!(
            "SELECT f.check_id, COALESCE(c.title, f.check_id), COALESCE(f.provider, ''), f.priority, f.resource, f.evidence, f.command, f.source_url, NULLIF(c.doc_url, '')
             FROM findings f LEFT JOIN checks c ON c.check_id = f.check_id
             WHERE f.run_id IN {LATEST}
             ORDER BY f.provider, f.priority, f.check_id, f.resource"
        ))?
        .query_map([], |r| {
            Ok(Finding {
                check_id: r.get(0)?,
                title: r.get(1)?,
                provider: r.get(2)?,
                priority: r.get(3)?,
                resource: r.get(4)?,
                evidence: r.get(5)?,
                command: r.get(6)?,
                source_url: r.get(7)?,
                fix_url: r.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?;

    let controls = db
        .prepare("SELECT check_id, framework, version, control_id FROM check_controls ORDER BY framework, version, control_id")?
        .query_map([], |r| Ok(Control { check_id: r.get(0)?, framework: r.get(1)?, version: r.get(2)?, control_id: r.get(3)? }))?
        .collect::<Result<_, _>>()?;

    let coverage = db
        .prepare(&format!(
            "SELECT framework, version, COUNT(*) FROM coverage WHERE run_id IN {LATEST} GROUP BY framework, version ORDER BY framework, version"
        ))?
        .query_map([], |r| Ok(Coverage { framework: r.get(0)?, version: r.get(1)?, checked: r.get(2)? }))?
        .collect::<Result<_, _>>()?;

    let errors = db
        .prepare(&format!("SELECT label, COALESCE(message, '') FROM errors WHERE run_id IN {LATEST} ORDER BY label"))?
        .query_map([], |r| Ok(ReadError { label: r.get(0)?, message: r.get(1)? }))?
        .collect::<Result<_, _>>()?;

    let mut data = PostureData { path: path.to_string_lossy().into_owned(), runs, findings, controls, coverage, errors, report: None };
    data.report = Some(report::build(&data));
    Ok(data)
}

// ---------------- helpers shared by the checks ----------------

use serde_json::Value;

/// `v[key]` as a list (or `v` itself when key is ""); missing or wrong type gives an empty list.
pub fn arr(v: &Value, key: &str) -> Vec<Value> {
    let target = if key.is_empty() { Some(v) } else { v.get(key) };
    target.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `v[key]` as a list of strings.
pub fn strs(v: &Value, key: &str) -> Vec<String> {
    arr(v, key).iter().filter_map(|x| x.as_str().map(String::from)).collect()
}

pub fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(String::from)
}

/// "a, b, c and 3 more": the first few items, and how many were left out.
pub fn summarise(items: &[String], limit: usize) -> String {
    let shown = items.iter().take(limit).cloned().collect::<Vec<_>>().join(", ");
    match items.len().saturating_sub(limit) {
        0 => shown,
        extra => format!("{shown} and {extra} more"),
    }
}

// ---------------- running a scan ----------------

/// What the page may ask for. Anything else is refused.
struct Provider {
    id: &'static str,
    /// The packages one button runs, in order, each with its own sign-in or credentials and its own run.
    /// Each has its offline sample data for "Try with sample data" under the bundled posture/fixtures.
    packages: &'static [(&'static engine::Package, &'static str)],
}

const PROVIDERS: &[Provider] = &[
    Provider { id: "google", packages: &[(&google::PACKAGE, "google")] },
    Provider { id: "microsoft", packages: &[(&microsoft::PACKAGE, "entra"), (&azure::PACKAGE, "azure")] },
    Provider { id: "aws", packages: &[(&aws::PACKAGE, "aws")] },
];

/// The bundled sample data: the app's resources when installed, the repo checkout when developing.
fn fixtures_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let bundled = app.path().resource_dir().map_err(|e| e.to_string())?.join("posture").join("fixtures");
    if bundled.is_dir() {
        return Ok(bundled);
    }
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../posture/fixtures");
    if checkout.is_dir() {
        return Ok(checkout);
    }
    Err("The sample data is missing from this install. Reinstall AssessIT.".into())
}

#[derive(Default)]
pub struct PostureState {
    /// Set while a scan runs: the cancel switch for it. One scan at a time.
    cancel: Mutex<Option<Arc<AtomicBool>>>,
}

/// Runs one provider's scan (live, or on its sample files) and returns where its database is.
#[allow(clippy::too_many_arguments)]
fn run_provider(
    provider: &Provider,
    sample: bool,
    data: &Path,
    fixtures_root: Option<&Path>,
    version: &str,
    cancel: Arc<AtomicBool>,
    say: Arc<dyn Fn(String) + Send + Sync>,
    open: Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<PathBuf, String> {
    let folder = data.join(if sample { "sample" } else { "scans" });
    let db = folder.join("posture.db");
    // The Entra sign-in leaves its refresh token here so the Azure part can reuse it.
    let shared: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    for (n, (package, fixtures)) in provider.packages.iter().enumerate() {
        let out = folder.join(if n == 0 { provider.id.to_string() } else { package.package.replace("checks.", "") });
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let connect: Option<engine::Connect> = match package.package {
            "checks.google" => Some(google::connect(open.clone(), load_workspace_client(&data))),
            "checks.entra" => Some(microsoft::connect(open.clone(), shared.clone(), load_microsoft_app(&data))),
            "checks.azure" => Some(azure::connect(open.clone(), shared.clone(), load_microsoft_app(&data))),
            _ => Some(aws::connect(aws::read_key(&data))),
        };
        let now = if sample && package.package == "checks.entra" {
            // Expiry checks depend on today's date, so the sample is pinned to keep its result stable.
            chrono::DateTime::parse_from_rfc3339("2026-12-07T00:00:00Z").map_err(|e| e.to_string())?.with_timezone(&chrono::Utc)
        } else {
            chrono::Utc::now()
        };
        say(format!("Scan: {}{}", package.package, if sample { " (sample data, nothing is contacted)" } else { "" }));
        let result = engine::run(
            package,
            engine::RunOptions {
                out_dir: out,
                db_path: db.clone(),
                fixtures: if sample { fixtures_root.map(|r| r.join(fixtures)) } else { None },
                now,
                git_ref: format!("v{version}"),
                cancel: cancel.clone(),
                say: say.clone(),
                connect,
            },
        );
        match result {
            Ok((findings, errors)) => {
                say(format!("{} findings, {} skipped reads.", findings.len(), errors.len()));
            }
            // The first package failing stops the scan with its message. A later one that can't start is saved as an
            // incomplete run, so the report says the part is missing instead of showing it as clean.
            Err(e) if n > 0 && e != "Cancelled." => {
                say(format!("{} could not run: {e}", package.package));
                engine::record_failure(package, &db, &format!("v{version}"), &e)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(db)
}

/// Runs one provider's scan (or its offline sample) and returns the latest results.
#[tauri::command]
pub async fn posture_run(app: AppHandle, state: State<'_, PostureState>, provider: String, sample: bool) -> Result<PostureData, String> {
    let provider = PROVIDERS.iter().find(|p| p.id == provider).ok_or("Unknown provider.")?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut slot = state.cancel.lock().map_err(|e| e.to_string())?;
        if slot.is_some() {
            return Err("A scan is already running.".into());
        }
        *slot = Some(cancel.clone());
    }
    let result = async {
        let data = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture");
        let fixtures = if sample { Some(fixtures_dir(&app)?) } else { None };
        let (say_app, open_app) = (app.clone(), app.clone());
        let say: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |l| {
            let _ = say_app.emit("posture-log", l);
        });
        let open: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |url| {
            use tauri_plugin_opener::OpenerExt;
            let _ = open_app.opener().open_url(url, None::<&str>);
        });
        let version = env!("CARGO_PKG_VERSION").to_string();
        let db = tauri::async_runtime::spawn_blocking(move || {
            run_provider(provider, sample, &data, fixtures.as_deref(), &version, cancel, say, open)
        })
        .await
        .map_err(|e| e.to_string())??;
        load(&db).map_err(|e| format!("The scan finished but its database couldn't be read: {e}"))
    }
    .await;
    if let Ok(mut slot) = state.cancel.lock() {
        *slot = None;
    }
    result
}

/// The results of earlier scans, so the report is there when the app opens. None if nothing was scanned yet.
#[tauri::command]
pub async fn posture_load(app: AppHandle) -> Result<Option<PostureData>, String> {
    let db = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture").join("scans").join("posture.db");
    if !db.exists() {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(move || load(&db).map(Some).map_err(|e| format!("Couldn't read earlier scan results: {e}")))
        .await
        .map_err(|e| e.to_string())?
}

fn workspace_client_path(data: &Path) -> PathBuf {
    data.join("google_workspace_client.json")
}

/// The Workspace client the person added, if any. Only this machine ever has it.
fn load_workspace_client(data: &Path) -> Option<google::WorkspaceClient> {
    google::parse_client(&std::fs::read_to_string(workspace_client_path(data)).ok()?).ok()
}

#[derive(Serialize)]
pub struct WorkspaceStatus {
    /// The end of the client ID, so the person can tell which client is in use. None when no client is added.
    pub client: Option<String>,
    /// The Google Cloud project number that owns the client (the digits before the first dash in its ID).
    pub project: Option<String>,
}

fn status_of(data: &Path) -> WorkspaceStatus {
    let client = load_workspace_client(data);
    let first = |c: &google::WorkspaceClient| c.id.split('-').next().unwrap_or("").to_string();
    WorkspaceStatus {
        client: client.as_ref().map(|c| first(c).chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect()),
        project: client.as_ref().map(first).filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
    }
}

#[tauri::command]
pub fn posture_workspace_status(app: AppHandle) -> Result<WorkspaceStatus, String> {
    Ok(status_of(&app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture")))
}

/// Saves the client JSON the person downloaded from Google, after checking it reads as a Desktop app client.
#[tauri::command]
pub fn posture_workspace_set(app: AppHandle, json: String) -> Result<WorkspaceStatus, String> {
    google::parse_client(&json)?;
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture");
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let path = workspace_client_path(&data);
    std::fs::write(&path, json).map_err(|e| format!("Couldn't save the client: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(status_of(&data))
}

#[tauri::command]
pub fn posture_workspace_clear(app: AppHandle) -> Result<WorkspaceStatus, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture");
    let _ = std::fs::remove_file(workspace_client_path(&data));
    Ok(status_of(&data))
}

fn microsoft_app_path(data: &Path) -> PathBuf {
    data.join("microsoft_app.json")
}

/// The Entra app registration the person added, if any. Its two IDs are not secrets.
fn load_microsoft_app(data: &Path) -> Option<microsoft::MicrosoftApp> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(microsoft_app_path(data)).ok()?).ok()?;
    microsoft::parse_app(v["client_id"].as_str()?, v["tenant"].as_str()?).ok()
}

#[derive(Serialize)]
pub struct MicrosoftStatus {
    /// The end of the application ID, so the person can tell which app is in use. None when none is added.
    pub app: Option<String>,
}

fn microsoft_status(data: &Path) -> MicrosoftStatus {
    MicrosoftStatus { app: load_microsoft_app(data).map(|a| a.client_id.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect()) }
}

#[tauri::command]
pub fn posture_microsoft_status(app: AppHandle) -> Result<MicrosoftStatus, String> {
    Ok(microsoft_status(&app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture")))
}

/// Saves the two IDs from the app registration, after checking they read as IDs.
#[tauri::command]
pub fn posture_microsoft_set(app: AppHandle, client_id: String, tenant: String) -> Result<MicrosoftStatus, String> {
    let parsed = microsoft::parse_app(&client_id, &tenant)?;
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture");
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    std::fs::write(microsoft_app_path(&data), serde_json::json!({ "client_id": parsed.client_id, "tenant": parsed.tenant }).to_string())
        .map_err(|e| format!("Couldn't save the app: {e}"))?;
    Ok(microsoft_status(&data))
}

#[tauri::command]
pub fn posture_microsoft_clear(app: AppHandle) -> Result<MicrosoftStatus, String> {
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture");
    let _ = std::fs::remove_file(microsoft_app_path(&data));
    Ok(microsoft_status(&data))
}

#[derive(Serialize)]
pub struct BuiltinClients {
    pub google: bool,
    pub microsoft: bool,
}

/// Which sign-in clients this build carries, so the app only asks for setup that is needed.
#[tauri::command]
pub fn posture_builtin_clients() -> BuiltinClients {
    BuiltinClients { google: google::has_builtin_client(), microsoft: microsoft::has_builtin_client() }
}

#[derive(Serialize)]
pub struct AwsStatus {
    /// The end of the access key ID, so the person can tell which key is in use. None when no key is added.
    pub key: Option<String>,
}

fn aws_status(data: &Path) -> AwsStatus {
    AwsStatus { key: aws::read_key(data).map(|k| k.id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect()) }
}

fn posture_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture"))
}

#[tauri::command]
pub fn posture_aws_status(app: AppHandle) -> Result<AwsStatus, String> {
    Ok(aws_status(&posture_dir(&app)?))
}

/// Saves the access key from the CSV the person downloaded from AWS, after checking it reads as one.
#[tauri::command]
pub fn posture_aws_set(app: AppHandle, csv: String) -> Result<AwsStatus, String> {
    let data = posture_dir(&app)?;
    aws::save_key(&data, &aws::parse_access_key_csv(&csv)?)?;
    Ok(aws_status(&data))
}

#[tauri::command]
pub fn posture_aws_clear(app: AppHandle) -> Result<AwsStatus, String> {
    let data = posture_dir(&app)?;
    aws::forget_key(&data);
    Ok(aws_status(&data))
}

/// The exact permissions the scan needs, as an IAM policy to paste in.
#[tauri::command]
pub fn posture_aws_policy() -> String {
    aws::iam_policy()
}

/// Stops the running scan, if there is one. The scan notices between requests.
#[tauri::command]
pub fn posture_cancel(state: State<'_, PostureState>) {
    if let Ok(slot) = state.cancel.lock() {
        if let Some(flag) = slot.as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

/// The latest results as a PDF, base64 encoded for the save dialog. Reads the database the last scan wrote.
#[tauri::command]
pub async fn posture_pdf(app: AppHandle, sample: bool) -> Result<String, String> {
    use base64::Engine;
    let db = app.path().app_data_dir().map_err(|e| e.to_string())?.join("posture").join(if sample { "sample" } else { "scans" }).join("posture.db");
    let version = env!("CARGO_PKG_VERSION").to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let data = load(&db).map_err(|e| format!("Couldn't read the scan results: {e}"))?;
        let report = data.report.as_ref().ok_or("No report.")?;
        let bytes = report::pdf(report, &version, chrono::Utc::now())?;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    })
    .await
    .map_err(|e| e.to_string())?
}
