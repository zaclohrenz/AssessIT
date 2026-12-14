//! The check engine. A check is one function; the engine does all the reading.
//!
//! Pieces:
//!   Dataset    one REST endpoint, declared once. The request guard is built from these.
//!   ScopeKind  what a check runs against: the tenant, a project, a region, and so on.
//!   Api        the only HTTP client. It sends only requests that match a declared Dataset.
//!   Source     fetches datasets (live or from fixture files), caches them, saves the raw JSON.
//!   run()      runs every check in a package and writes the outputs.
//!
//! Blocking on purpose: a scan runs on its own thread, and the cancel switch is checked between requests.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::{catalog, store};

pub const REPO_URL: &str = "https://github.com/zaclohrenz/AssessIT";

/// A read that failed. The scan records it and carries on with the next check.
#[derive(Debug, Clone)]
pub struct SourceError(pub String);
impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Paging {
    None,
    /// Google: nextPageToken is sent back as pageToken.
    PageToken,
    /// Microsoft Graph and Azure Resource Manager: follow @odata.nextLink or nextLink.
    NextLink,
    /// AWS: nextToken is sent back as NextToken.
    NextToken,
}

/// A "this API is not enabled" 403 that names the project being scanned (not the one the request is billed to).
pub(super) fn disabled_in_scanned_project(error: &str, scope: &[(String, String)]) -> bool {
    error.starts_with(&format!("HTTP 403{SERVICE_DISABLED}")) && scope.iter().any(|(_, v)| !v.is_empty() && error.contains(v.as_str()))
}

/// Marks a 403 that means "this API is not switched on in the project" (see Source::fetch).
const SERVICE_DISABLED: &str = " (API not enabled)";

pub struct Dataset {
    pub name: &'static str,
    pub scope: &'static str,
    pub url: &'static str,
    pub method: &'static str,
    pub items_key: Option<&'static str>,
    pub paging: Paging,
    pub params: &'static [(&'static str, &'static str)],
    /// A POST that only reads (Google's getIamPolicy takes an empty body).
    pub post_body: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub doc: &'static str,
    /// The guard also requires the fixed query parameters to match exactly. AWS puts the API action in
    /// the query string (Action=DescribeRegions), so the URL alone would not tell a read from a delete.
    pub pin_params: bool,
    /// Read only if the account can (Defender for Cloud results). A refusal or "not enabled" is logged and skipped
    /// instead of failing the scan, because it only means the extra source isn't there.
    pub optional: bool,
}

impl Dataset {
    pub const BASE: Dataset = Dataset {
        name: "", scope: "tenant", url: "", method: "GET", items_key: None, paging: Paging::None,
        params: &[], post_body: false, doc: "", pin_params: false, optional: false,
    };

    pub fn base(&self, scope: &[(String, String)], quote: bool) -> String {
        render(self.url, scope, quote)
    }

    pub fn rendered_params(&self, scope: &[(String, String)], quote: bool) -> Vec<(String, String)> {
        self.params.iter().map(|(k, v)| ((*k).to_string(), render(v, scope, quote))).collect()
    }

    /// "GET https://host/path?query", the line shown to people and logged.
    pub fn describe(&self, scope: &[(String, String)], quote: bool) -> String {
        format!("{} {}{}", self.method, self.base(scope, quote), qs(&self.rendered_params(scope, quote)))
    }
}

pub struct ScopeKind {
    pub name: &'static str,
    pub parent: Option<&'static str>,
    pub dataset: Option<&'static str>,
    pub key: Option<&'static str>,
    /// The scope value for one row of the listing dataset, or None to skip the row.
    pub pick: fn(&Value) -> Option<String>,
}

impl ScopeKind {
    pub const ROOT: ScopeKind = ScopeKind { name: "tenant", parent: None, dataset: None, key: None, pick: |_| None };
}

pub struct Fail {
    pub resource: Option<String>,
    pub evidence: String,
}

pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub provider: &'static str,
    pub scope: &'static str,
    /// The published controls (CIS, or NIST SP 800-53 where CIS has none) this check relates to. Their levels decide its priority.
    pub refs: &'static [catalog::Reference],
    pub doc: &'static str,
    pub origin: &'static str,
    /// The rule in words: what it tests, why it matters, how to fix it.
    pub description: &'static str,
    /// Every dataset the check reads. Reading anything else is an error, so this list is the truth.
    pub reads: &'static [&'static str],
    pub file: &'static str,
    pub line: u32,
    pub run: fn(&mut Ctx) -> Result<Vec<Fail>, SourceError>,
}

pub struct Package {
    /// What the page and the database call it ("checks.google" is the value stored in runs.package).
    pub package: &'static str,
    #[allow(dead_code)]
    pub providers: &'static [&'static str],
    pub datasets: &'static [Dataset],
    pub scopes: &'static [ScopeKind],
    pub checks: &'static [Check],
    /// Runs once before the checks on a live scan (Google picks its billing project here).
    pub prepare: Option<fn(&mut Source) -> Result<(), SourceError>>,
}

// ---------------- templating and URLs ----------------

const QUERY: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

pub fn pct(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, QUERY).to_string()
}

fn render(template: &str, scope: &[(String, String)], quote: bool) -> String {
    let mut text = template.to_string();
    for (k, v) in scope {
        text = text.replace(&format!("{{{k}}}"), &if quote { pct(v) } else { v.clone() });
    }
    text
}

pub fn qs(params: &[(String, String)]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let body: Vec<String> = params.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect();
    format!("?{}", body.join("&"))
}

/// Does `url` (no query) match the declared URL, where each {placeholder} stands for one path segment
/// (one or more characters that are not / ? #)?
fn matches_template(template: &str, url: &str) -> bool {
    let mut parts = template.split('{');
    let mut literals = vec![parts.next().unwrap_or("")];
    for part in parts {
        match part.split_once('}') {
            Some((_, lit)) => literals.push(lit),
            None => return false,
        }
    }
    let Some(mut rest) = url.strip_prefix(literals[0]) else { return false };
    for lit in &literals[1..] {
        let seg_end = if lit.is_empty() {
            rest.len()
        } else {
            match rest.find(lit) {
                Some(p) => p,
                None => return false,
            }
        };
        let seg = &rest[..seg_end];
        if seg.is_empty() || seg.contains(['/', '?', '#']) {
            return false;
        }
        rest = &rest[seg_end + lit.len()..];
    }
    rest.is_empty()
}

// ---------------- reading responses ----------------

/// XML tags that always mean "a list of things" in the AWS responses this tool reads.
const XML_LIST_TAGS: [&str; 4] = ["item", "member", "entry", "Bucket"];

/// AWS answers in XML. This turns an element into plain JSON values so checks read it like any other
/// response. An element whose children are all list tags becomes an array; an empty element becomes "".
/// Namespaces are dropped. Nothing is evaluated.
pub fn xml_to_value(node: roxmltree::Node) -> Value {
    let kids: Vec<_> = node.children().filter(|n| n.is_element()).collect();
    if kids.is_empty() {
        return Value::String(node.text().unwrap_or("").trim().to_string());
    }
    if kids.iter().all(|k| XML_LIST_TAGS.contains(&k.tag_name().name())) {
        return Value::Array(kids.into_iter().map(xml_to_value).collect());
    }
    let mut map = serde_json::Map::new();
    for k in kids {
        map.insert(k.tag_name().name().to_string(), xml_to_value(k));
    }
    Value::Object(map)
}

/// JSON for Google and Microsoft, XML for AWS.
pub fn parse_body(text: &str) -> Result<Value, SourceError> {
    let t = text.trim_start();
    if t.starts_with('<') {
        let doc = roxmltree::Document::parse(t).map_err(|e| SourceError(format!("unreadable XML: {e}")))?;
        return Ok(xml_to_value(doc.root_element()));
    }
    if t.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|e| SourceError(format!("unreadable JSON: {e}")))
}

// ---------------- command log ----------------

pub struct CommandLog {
    path: PathBuf,
    say: Arc<dyn Fn(String) + Send + Sync>,
}

impl CommandLog {
    pub fn new(dir: &Path, say: Arc<dyn Fn(String) + Send + Sync>) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        Ok(CommandLog { path: dir.join("commands.log"), say })
    }

    /// One tab-separated line: UTC time, status, exact request.
    pub fn record(&self, status: &str, text: &str) {
        let stamp = Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{stamp}\t{status}\t{text}");
        }
    }

    pub fn say(&self, line: String) {
        (self.say)(line);
    }
}

// ---------------- the only HTTP client ----------------

/// Builds the connection for a live scan: signs in, or reads keys, then returns the Api.
pub type Connect = Box<dyn FnOnce(Arc<CommandLog>, Arc<AtomicBool>) -> Result<Api, SourceError>>;

pub type Auth = Box<dyn FnMut(&str, &str) -> Result<Vec<(String, String)>, SourceError> + Send>;

struct Allowed {
    method: &'static str,
    url: &'static str,
    fixed: Vec<(String, String)>,
}

pub struct Api {
    log: Arc<CommandLog>,
    auth: Auth,
    allowed: Vec<Allowed>,
    /// Sent with every request (Google's billing project).
    pub extra_headers: Vec<(String, String)>,
    /// Optional abilities the sign-in granted (Google: "workspace"). A check that needs one skips itself without it.
    pub capabilities: Vec<String>,
    pub history: Vec<(String, String, String)>,
    client: reqwest::blocking::Client,
    cancel: Arc<AtomicBool>,
}

impl Api {
    pub fn new(log: Arc<CommandLog>, auth: Auth, cancel: Arc<AtomicBool>) -> Self {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .user_agent(concat!("AssessIT/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Api { log, auth, allowed: Vec::new(), extra_headers: Vec::new(), capabilities: Vec::new(), history: Vec::new(), client, cancel }
    }

    pub fn allow(&mut self, datasets: &'static [Dataset]) {
        for ds in datasets {
            let fixed = if ds.pin_params {
                ds.params.iter().filter(|(_, v)| !v.contains('{')).map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
            } else {
                Vec::new()
            };
            self.allowed.push(Allowed { method: ds.method, url: ds.url, fixed });
        }
    }

    /// Refuses anything that is not a declared read. Called before every request.
    pub fn guard(&self, method: &str, url: &str) -> Result<(), SourceError> {
        let (base, query) = url.split_once('?').unwrap_or((url, ""));
        let given: Vec<(String, String)> = query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (decode(k), decode(v))
            })
            .collect();
        for a in &self.allowed {
            if a.method == method
                && matches_template(a.url, base)
                && a.fixed.iter().all(|(k, v)| {
                    let found: Vec<&String> = given.iter().filter(|(gk, _)| gk == k).map(|(_, gv)| gv).collect();
                    found.len() == 1 && found[0] == v
                })
            {
                return Ok(());
            }
        }
        Err(SourceError(format!("refusing request not declared as a Dataset: {method} {base}")))
    }

    pub fn request(&mut self, method: &str, url: &str, body: Option<&Value>) -> Result<Value, SourceError> {
        self.guard(method, url)?;
        if self.cancel.load(Ordering::Relaxed) {
            return Err(SourceError("Cancelled.".into()));
        }
        self.log.record(method, url);
        self.log.say(format!("+ {method} {url}"));
        let mut headers = (self.auth)(method, url)?;
        headers.extend(self.extra_headers.iter().cloned());
        let mut req = self.client.request(method.parse().map_err(|_| SourceError("bad method".into()))?, url);
        for (k, v) in &headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let record = |this: &mut Self, status: &str| this.history.push((method.to_string(), url.to_string(), status.to_string()));
        match req.send() {
            Err(e) => {
                self.log.record("FAILED", &format!("{method} {url} -> {e}"));
                record(self, "network error");
                Err(SourceError(format!("network error: {}", e.without_url())))
            }
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().unwrap_or_default();
                if !status.is_success() {
                    let detail: String = text.chars().take(300).collect();
                    self.log.record("FAILED", &format!("{method} {url} -> HTTP {}", status.as_u16()));
                    record(self, &format!("HTTP {}", status.as_u16()));
                    // The reason sits past the first 300 characters, so note it before cutting the text.
                    let disabled = if status.as_u16() == 403 && text.contains("SERVICE_DISABLED") { SERVICE_DISABLED } else { "" };
                    return Err(SourceError(format!("HTTP {}{disabled}: {detail}", status.as_u16())));
                }
                let value = parse_body(&text)?;
                self.log.record("OK", &format!("{method} {url}"));
                record(self, "OK");
                Ok(value)
            }
        }
    }

    pub fn dataset(&mut self, ds: &Dataset, scope: &[(String, String)]) -> Result<Value, SourceError> {
        let base = ds.base(scope, true);
        // qs() does the encoding, so start from the unencoded parameter values.
        let raw: Vec<(String, String)> = ds.rendered_params(scope, false);
        let body = if ds.post_body { Some(json!({})) } else { None };
        if ds.paging == Paging::None {
            return self.request(ds.method, &format!("{base}{}", qs(&raw)), body.as_ref());
        }
        let mut items: Vec<Value> = Vec::new();
        let mut token: Option<String> = None;
        let mut next: Option<String> = None;
        loop {
            let url = match ds.paging {
                Paging::PageToken | Paging::NextToken => {
                    let mut q = raw.clone();
                    if let Some(t) = &token {
                        q.push((if ds.paging == Paging::PageToken { "pageToken" } else { "NextToken" }.into(), t.clone()));
                    }
                    format!("{base}{}", qs(&q))
                }
                _ => next.clone().unwrap_or_else(|| format!("{base}{}", qs(&raw))),
            };
            let page = self.request("GET", &url, None)?;
            match page.get(ds.items_key.unwrap_or("")) {
                Some(Value::Array(a)) => items.extend(a.iter().cloned()),
                Some(Value::Null) | None => {}
                Some(other) => items.push(other.clone()),
            }
            let more = match ds.paging {
                Paging::PageToken => page.get("nextPageToken").and_then(Value::as_str).map(String::from),
                Paging::NextToken => page.get("nextToken").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from),
                _ => page.get("@odata.nextLink").or_else(|| page.get("nextLink")).and_then(Value::as_str).map(String::from),
            };
            match (ds.paging, more) {
                (_, None) => return Ok(Value::Array(items)),
                (Paging::NextLink, m) => next = m,
                (_, m) => token = m,
            }
        }
    }
}

fn decode(s: &str) -> String {
    percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned()
}

// ---------------- reading datasets ----------------

pub struct Source {
    pub pkg: &'static Package,
    pub api: Option<Api>,
    pub log: Arc<CommandLog>,
    pub(super) fixtures: Option<PathBuf>,
    pub(super) raw_dir: PathBuf,
    pub errors: BTreeMap<String, String>,
    pub now: DateTime<Utc>,
    pub(super) cache: HashMap<(String, Vec<(String, String)>), Value>,
}

impl Source {
    pub fn dataset(&self, name: &str) -> &'static Dataset {
        self.pkg.datasets.iter().find(|d| d.name == name).unwrap_or_else(|| panic!("undeclared dataset {name}"))
    }

    fn kind(&self, name: &str) -> &'static ScopeKind {
        self.pkg.scopes.iter().find(|k| k.name == name).unwrap_or_else(|| panic!("unknown scope {name}"))
    }

    /// The keys a scope carries, outermost first (project, then service_account, ...).
    fn chain(&self, kind: &str) -> Vec<&'static str> {
        let k = self.kind(kind);
        let mut up = k.parent.map(|p| self.chain(p)).unwrap_or_default();
        if let Some(key) = k.key {
            up.push(key);
        }
        up
    }

    fn scope_for(&self, ds: &Dataset, scope: &[(String, String)]) -> Vec<(String, String)> {
        let keys = self.chain(ds.scope);
        scope.iter().filter(|(k, _)| keys.contains(&k.as_str())).cloned().collect()
    }

    fn file_name(&self, ds: &Dataset, scope: &[(String, String)]) -> String {
        let leaf = self.chain(ds.scope);
        let suffix = leaf.last().and_then(|l| scope.iter().find(|(k, _)| k == l)).map(|(_, v)| format!("__{v}")).unwrap_or_default();
        format!("{}{suffix}.json", ds.name.replace('.', "__"))
    }

    pub fn fetch(&mut self, ds: &Dataset, scope: &[(String, String)]) -> Result<Value, SourceError> {
        let key = (ds.name.to_string(), scope.to_vec());
        if let Some(v) = self.cache.get(&key) {
            return Ok(v.clone());
        }
        let label = if scope.is_empty() { ds.name.to_string() } else { format!("{}[{}]", ds.name, scope.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(",")) };
        let fname = self.file_name(ds, scope);
        let data = if let Some(dir) = &self.fixtures {
            let path = dir.join(&fname);
            let text = std::fs::read_to_string(&path).map_err(|_| SourceError(format!("no fixture {fname}")));
            self.log.record("FIXTURE", &label);
            text.and_then(|t| serde_json::from_str(&t).map_err(|e| SourceError(e.to_string())))
        } else {
            match self.api.as_mut() {
                Some(api) => api.dataset(ds, scope),
                None => Err(SourceError("no connection".into())),
            }
        };
        let data = match data {
            // Google answers 403 SERVICE_DISABLED when an API was never switched on in a project. A project
            // that has never used Compute Engine has no firewall rules, so this is "nothing there", not a
            // failed read. That holds only when the project named in the error is the one being scanned. If it is
            // the project the request is billed to, nothing was read, so it stays an error, as does any other 403.
            Err(e) if disabled_in_scanned_project(&e.0, scope) => {
                let note = format!("{label}: the API is not enabled in this project, so there is nothing to check");
                self.log.record("SKIPPED", &note);
                self.log.say(note);
                self.cache.insert(key, Value::Array(Vec::new()));
                return Ok(Value::Array(Vec::new()));
            }
            Err(e) if ds.optional && e.0 != "Cancelled." => {
                let note = format!("{label}: not available to this account, skipped ({})", e.0.chars().take(120).collect::<String>());
                self.log.record("SKIPPED", &note);
                self.log.say(note);
                self.cache.insert(key, Value::Array(Vec::new()));
                return Ok(Value::Array(Vec::new()));
            }
            other => other.inspect_err(|e| {
                self.errors.insert(label.clone(), e.0.clone());
            })?,
        };
        let _ = std::fs::create_dir_all(&self.raw_dir);
        if let Ok(text) = serde_json::to_string_pretty(&data) {
            let _ = std::fs::write(self.raw_dir.join(&fname), text);
        }
        self.cache.insert(key, data.clone());
        Ok(data)
    }

    /// Every scope value a check of this kind runs against.
    fn enumerate(&mut self, kind: &str) -> Vec<Vec<(String, String)>> {
        let k = self.kind(kind);
        let Some(parent) = k.parent else { return vec![Vec::new()] };
        let ds = self.dataset(k.dataset.expect("scope with a parent lists a dataset"));
        let mut out = Vec::new();
        for parent_scope in self.enumerate(parent) {
            let ds_scope = self.scope_for(ds, &parent_scope);
            let Ok(rows) = self.fetch(ds, &ds_scope) else { continue };
            for row in rows.as_array().cloned().unwrap_or_default() {
                if let Some(value) = (k.pick)(&row) {
                    let mut s = parent_scope.clone();
                    s.push((k.key.expect("key").to_string(), value));
                    out.push(s);
                }
            }
        }
        out
    }
}

/// What a check sees: its scope, a way to read datasets, and helpers to report results.
pub struct Ctx<'a> {
    source: &'a mut Source,
    scope: Vec<(String, String)>,
    reads: &'static [&'static str],
    pub now: DateTime<Utc>,
    pub resource: String,
    used: Vec<String>,
}

impl Ctx<'_> {
    /// Whether an optional ability is on: always for the sample files, and for a live scan only if the sign-in granted it.
    pub fn enabled(&self, capability: &str) -> bool {
        self.source.fixtures.is_some() || self.source.api.as_ref().is_some_and(|a| a.capabilities.iter().any(|c| c == capability))
    }

    pub fn get(&mut self, name: &str) -> Result<Value, SourceError> {
        if !self.reads.contains(&name) {
            return Err(SourceError(format!("check read {name}, which it does not declare in `reads`")));
        }
        let ds = self.source.dataset(name);
        let scope = self.source.scope_for(ds, &self.scope);
        let line = ds.describe(&scope, true);
        let data = self.source.fetch(ds, &scope)?;
        if !self.used.contains(&line) {
            self.used.push(line);
        }
        Ok(data)
    }

    pub fn fail(&self, evidence: impl Into<String>) -> Fail {
        Fail { resource: None, evidence: evidence.into() }
    }

    pub fn fail_on(&self, evidence: impl Into<String>, resource: impl Into<String>) -> Fail {
        Fail { resource: Some(resource.into()), evidence: evidence.into() }
    }
}

// ---------------- running a package ----------------

pub struct Finding {
    pub native_id: String,
    pub provider: String,
    pub title: String,
    pub priority: String,
    pub resource: String,
    pub evidence: String,
    pub command: String,
    pub source_file: String,
    pub source_line: u32,
    pub source_url: String,
    pub doc_url: String,
    pub origin: String,
    pub controls: String,
}

pub struct CheckRow {
    pub check_id: String,
    pub scope: String,
    pub outcome: &'static str,
    pub finding_count: usize,
}

pub struct RunOptions {
    pub out_dir: PathBuf,
    pub db_path: PathBuf,
    pub fixtures: Option<PathBuf>,
    pub now: DateTime<Utc>,
    /// The tag or commit the source links point at.
    pub git_ref: String,
    pub cancel: Arc<AtomicBool>,
    pub say: Arc<dyn Fn(String) + Send + Sync>,
    /// Builds the connection for a live scan (sign-in happens here). Not called for fixtures.
    pub connect: Option<Connect>,
}

pub fn source_link(git_ref: &str, file: &str, line: u32) -> String {
    format!("{REPO_URL}/blob/{git_ref}/src-tauri/{file}#L{line}")
}

pub fn run(pkg: &'static Package, opts: RunOptions) -> Result<(Vec<Finding>, BTreeMap<String, String>), String> {
    let started = Utc::now();
    let log = Arc::new(CommandLog::new(&opts.out_dir, opts.say.clone()).map_err(|e| e.to_string())?);
    let mode = if opts.fixtures.is_some() { "fixtures" } else { "live" };
    let mut api = match (opts.fixtures.is_some(), opts.connect) {
        (false, Some(connect)) => Some(connect(log.clone(), opts.cancel.clone()).map_err(|e| e.0)?),
        _ => None,
    };
    if let Some(a) = api.as_mut() {
        a.allow(pkg.datasets);
    }
    let mut source = Source {
        pkg,
        api,
        log: log.clone(),
        fixtures: opts.fixtures.clone(),
        raw_dir: opts.out_dir.join("raw"),
        errors: BTreeMap::new(),
        now: opts.now,
        cache: HashMap::new(),
    };
    if opts.fixtures.is_none() {
        if let Some(prepare) = pkg.prepare {
            prepare(&mut source).map_err(|e| e.0)?;
        }
    }
    let mut checks: Vec<&'static Check> = pkg.checks.iter().collect();
    checks.sort_by_key(|c| c.id);
    let mut findings = Vec::new();
    let mut check_rows = Vec::new();
    for c in &checks {
        for scope in source.enumerate(c.scope) {
            if opts.cancel.load(Ordering::Relaxed) {
                return Err("Cancelled.".into());
            }
            let resource = if scope.is_empty() { "tenant".to_string() } else { scope.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join("/") };
            let now = source.now;
            let mut ctx = Ctx { source: &mut source, scope, reads: c.reads, now, resource: resource.clone(), used: Vec::new() };
            match (c.run)(&mut ctx) {
                Err(e) => {
                    if opts.cancel.load(Ordering::Relaxed) {
                        return Err("Cancelled.".into());
                    }
                    ctx.source.errors.entry(format!("{}[{}]", c.id, resource)).or_insert(e.0);
                    check_rows.push(CheckRow { check_id: c.id.into(), scope: resource, outcome: "error", finding_count: 0 });
                }
                Ok(results) => {
                    let command = ctx.used.join("; ");
                    for r in &results {
                        findings.push(Finding {
                            native_id: c.id.into(),
                            provider: c.provider.into(),
                            title: c.title.into(),
                            priority: catalog::priority_for(c).into(),
                            resource: r.resource.clone().unwrap_or_else(|| resource.clone()),
                            evidence: r.evidence.clone(),
                            command: command.clone(),
                            source_file: c.file.into(),
                            source_line: c.line,
                            source_url: source_link(&opts.git_ref, c.file, c.line),
                            doc_url: c.doc.into(),
                            origin: c.origin.into(),
                            controls: catalog::controls_for(c),
                        });
                    }
                    check_rows.push(CheckRow { check_id: c.id.into(), scope: resource, outcome: "ok", finding_count: results.len() });
                }
            }
        }
    }
    let coverage = catalog::coverage_rows(&checks);
    write_outputs(&opts.out_dir, &findings, &source.errors).map_err(|e| e.to_string())?;
    let requests = source.api.as_ref().map(|a| a.history.clone()).unwrap_or_default();
    store::record_run(
        &opts.db_path,
        &store::RunData {
            package: pkg.package,
            mode,
            git_ref: &opts.git_ref,
            started,
            finished: Utc::now(),
            findings: &findings,
            errors: &source.errors,
            check_rows: &check_rows,
            coverage: &coverage,
            checks: &checks,
            requests: &requests,
        },
    )
    .map_err(|e| format!("Couldn't save the results: {e}"))?;
    Ok((findings, source.errors))
}

fn write_outputs(dir: &Path, findings: &[Finding], errors: &BTreeMap<String, String>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let list: Vec<Value> = findings
        .iter()
        .map(|f| {
            json!({"native_id": f.native_id, "provider": f.provider, "title": f.title, "priority": f.priority,
                   "resource": f.resource, "evidence": f.evidence, "command": f.command, "source_file": f.source_file,
                   "source_line": f.source_line, "source_url": f.source_url, "doc_url": f.doc_url, "origin": f.origin,
                   "controls": f.controls})
        })
        .collect();
    std::fs::write(dir.join("findings.json"), serde_json::to_string_pretty(&list)?)?;
    std::fs::write(dir.join("_errors.json"), serde_json::to_string_pretty(errors)?)
}

/// Saves a run that could not start (sign-in refused, no access) so the page shows it as incomplete
/// instead of showing the previous scan as if nothing had changed.
pub fn record_failure(pkg: &'static Package, db_path: &Path, git_ref: &str, message: &str) -> Result<(), String> {
    let now = Utc::now();
    let mut errors = BTreeMap::new();
    errors.insert(pkg.package.to_string(), message.to_string());
    let checks: Vec<&'static Check> = Vec::new();
    store::record_run(
        db_path,
        &store::RunData { package: pkg.package, mode: "live", git_ref, started: now, finished: now, findings: &[], errors: &errors, check_rows: &[], coverage: &[], checks: &checks, requests: &[] },
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}
