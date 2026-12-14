use super::auth::*;
use super::engine::*;
use super::*;
use chrono::TimeZone;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../posture")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("assessit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn quiet() -> Arc<dyn Fn(String) + Send + Sync> {
    Arc::new(|_| {})
}

fn run_fixture(pkg: &'static Package, fixtures: &str, name: &str) -> (Vec<engine::Finding>, std::collections::BTreeMap<String, String>, PathBuf) {
    let dir = temp(name);
    let now = chrono::Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap();
    let db = dir.join("p.db");
    let (f, e) = run(
        pkg,
        RunOptions { out_dir: dir.join("out"), db_path: db.clone(), fixtures: Some(root().join("fixtures").join(fixtures)), now,
            git_ref: "v9.9.9".into(), cancel: Arc::new(AtomicBool::new(false)), say: quiet(), connect: None },
    )
    .unwrap();
    (f, e, db)
}

fn api_for(datasets: &'static [Dataset]) -> Api {
    let log = Arc::new(CommandLog::new(&temp("guard"), quiet()).unwrap());
    let mut api = Api::new(log, Box::new(|_, _| Ok(vec![])), Arc::new(AtomicBool::new(false)));
    api.allow(datasets);
    api
}

// ---------------- the findings on the sample files stay what we expect ----------------

#[test]
/// `UPDATE_GOLDEN=1 cargo test findings_on_the_sample_files` rewrites the expected file after a deliberate change.
fn findings_on_the_sample_files_match_the_expected_file() {
    let mut updated = serde_json::Map::new();
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(root().join("fixtures/expected_findings.json")).unwrap()).unwrap();
    for (key, pkg, fixtures) in [("google", &google::PACKAGE, "google"), ("microsoft", &microsoft::PACKAGE, "entra"), ("azure", &azure::PACKAGE, "azure"), ("aws", &aws::PACKAGE, "aws")] {
        let (findings, errors, _) = run_fixture(pkg, fixtures, key);
        assert!(errors.is_empty(), "{key}: {errors:?}");
        let mut got: Vec<Value> = findings
            .iter()
            .map(|f| serde_json::json!({"native_id": f.native_id, "provider": f.provider, "priority": f.priority, "resource": f.resource,
                "evidence": f.evidence, "controls": f.controls, "command": f.command, "title": f.title}))
            .collect();
        let key_of = |v: &Value| (v["native_id"].as_str().unwrap().to_string(), v["resource"].as_str().unwrap().to_string(), v["evidence"].as_str().unwrap().to_string());
        got.sort_by_key(key_of);
        if std::env::var("UPDATE_GOLDEN").is_ok() {
            updated.insert(key.to_string(), Value::Array(got));
            continue;
        }
        let want = golden[key].as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{key}: count");
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g, w, "{key}");
        }
    }
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::write(root().join("fixtures/expected_findings.json"), serde_json::to_string_pretty(&Value::Object(updated)).unwrap() + "\n").unwrap();
    }
}

#[test]
fn every_check_is_documented_and_reads_only_what_it_declares() {
    let mut ids = std::collections::HashSet::new();
    for pkg in [&google::PACKAGE, &microsoft::PACKAGE, &azure::PACKAGE, &aws::PACKAGE] {
        for c in pkg.checks {
            assert!(ids.insert(c.id), "duplicate id {}", c.id);
            assert!(["P1", "P2", "NR"].contains(&catalog::priority_for(c)), "{}", c.id);
            assert!(c.doc.starts_with("https://"), "{} needs a vendor how-to-fix link", c.id);
            assert!(pkg.scopes.iter().any(|s| s.name == c.scope), "{} scope", c.id);
            for part in ["What it tests:", "Why it matters:", "How to fix:"] {
                assert!(c.description.contains(part), "{} is missing '{part}'", c.id);
            }
            for r in c.reads {
                assert!(pkg.datasets.iter().any(|d| d.name == *r), "{} reads undeclared {r}", c.id);
            }
            assert!(c.file.starts_with("src/posture/"), "{}", c.file);
        }
    }
}

#[test]
fn findings_link_to_the_check_in_the_rust_source_at_the_release_tag() {
    let (findings, _, _) = run_fixture(&google::PACKAGE, "google", "links");
    for f in &findings {
        assert!(f.source_url.starts_with("https://github.com/zaclohrenz/AssessIT/blob/v9.9.9/src-tauri/src/posture/google.rs#L"), "{}", f.source_url);
    }
}

#[test]
fn a_scan_writes_a_database_the_reader_understands() {
    let (_, _, db) = run_fixture(&google::PACKAGE, "google", "db");
    let d = load(&db).unwrap();
    assert_eq!(d.findings.len(), 9);
    assert_eq!(d.runs[0].package, "checks.google");
    assert!(d.coverage.iter().any(|c| c.framework == "CIS GCP" && c.checked == 4));
    assert!(d.findings.iter().all(|f| f.check_id.len() > 3 && !f.title.is_empty()));
}

#[test]
fn priority_comes_from_the_standards_level_not_from_us() {
    let by = |id: &str| [&google::PACKAGE, &microsoft::PACKAGE, &azure::PACKAGE, &aws::PACKAGE].iter().flat_map(|p| p.checks.iter()).find(|c| c.id == id).unwrap();
    assert_eq!(catalog::priority_for(by("CX-AWS-IAM-001")), "P1"); // CIS AWS 2.4 is Level 1
    assert_eq!(catalog::priority_for(by("CX-GCP-FW-001")), "P2"); // CIS GCP 3.6 and 3.7 are Level 2
    assert_eq!(catalog::priority_for(by("CX-ENT-004")), "P2"); // NIST AC-6 first appears in the Moderate baseline
    assert_eq!(catalog::priority_for(by("CX-ENT-002")), "P1"); // NIST IA-5 is in the Low baseline
    assert!(by("CX-ENT-004").refs.iter().all(|r| r.framework != "CIS Microsoft 365"));
}

#[test]
fn no_third_party_catalog_or_check_names_are_bundled() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("posture");
    assert!(!root.join("catalog").exists(), "the bundled benchmark catalog must stay out");
    let src = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/posture/google.rs")).unwrap();
    assert!(!src.to_lowercase().contains(concat!("pro", "wler")));
}

// ---------------- the request guard ----------------

#[test]
fn guard_refuses_anything_not_declared() {
    let google = api_for(google::DATASETS);
    for (m, u) in [
        ("DELETE", "https://cloudresourcemanager.googleapis.com/v1/projects/p"),
        ("POST", "https://cloudresourcemanager.googleapis.com/v1/projects/p:setIamPolicy"),
        ("PATCH", "https://storage.googleapis.com/storage/v1/b/bucket"),
        ("GET", "https://storage.googleapis.com/storage/v1/b/bucket/acl"),
    ] {
        assert!(google.guard(m, u).is_err(), "{m} {u}");
    }
    let entra = api_for(microsoft::DATASETS);
    assert!(entra.guard("GET", "https://graph.microsoft.com/v1.0/users/someone/authentication/methods").is_err());
    assert!(entra.guard("POST", "https://graph.microsoft.com/v1.0/applications").is_err());
}

#[test]
fn guard_allows_declared_reads_including_query_strings() {
    let google = api_for(google::DATASETS);
    google.guard("GET", "https://cloudresourcemanager.googleapis.com/v1/projects?pageToken=abc").unwrap();
    google.guard("POST", "https://cloudresourcemanager.googleapis.com/v1/projects/sample-a:getIamPolicy").unwrap();
    google.guard("GET", "https://iam.googleapis.com/v1/projects/sample-a/serviceAccounts/svc%40sample-a.iam.gserviceaccount.com/keys?keyTypes=USER_MANAGED").unwrap();
    api_for(microsoft::DATASETS).guard("GET", "https://graph.microsoft.com/v1.0/applications?$select=id,displayName").unwrap();
}

#[test]
fn aws_guard_pins_the_action() {
    let api = api_for(aws::DATASETS);
    api.guard("GET", "https://iam.amazonaws.com/?Action=GetAccountSummary&Version=2010-05-08").unwrap();
    api.guard("GET", "https://ec2.eu-west-1.amazonaws.com/?Action=DescribeSecurityGroups&Version=2016-11-15&MaxResults=1000&NextToken=abc").unwrap();
    for url in [
        "https://iam.amazonaws.com/?Action=DeleteUser&UserName=x&Version=2010-05-08",
        "https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08",
        "https://iam.amazonaws.com/?Version=2010-05-08",
        "https://iam.amazonaws.com/?Action=GetAccountSummary&Action=DeleteUser&Version=2010-05-08",
        "https://ec2.us-east-1.amazonaws.com/?Action=DeleteSecurityGroup&GroupId=sg-1&Version=2016-11-15",
        "https://ec2.us-east-1.amazonaws.com/?Action=AuthorizeSecurityGroupIngress&Version=2016-11-15",
        "https://s3.amazonaws.com/",
    ] {
        assert!(api.guard("GET", url).is_err(), "{url}");
    }
    assert!(api.guard("POST", "https://iam.amazonaws.com/?Action=GetAccountSummary&Version=2010-05-08").is_err());
    for ds in aws::DATASETS {
        assert!(ds.method == "GET" && ds.pin_params);
        let action = ds.params.iter().find(|(k, _)| *k == "Action").unwrap().1;
        assert!(["Get", "Describe", "List"].iter().any(|p| action.starts_with(p)), "{}", ds.name);
    }
}

// ---------------- AWS signing and credentials ----------------

#[test]
fn sigv4_matches_the_published_aws_get_vanilla_vector() {
    // AWS's SigV4 test suite, "get-vanilla": GET / on example.amazonaws.com, service "service", us-east-1.
    let now = chrono::Utc.with_ymd_and_hms(2015, 8, 30, 12, 36, 0).unwrap();
    let h = sign("GET", "example.amazonaws.com", "/", "", "service", "us-east-1", "AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", None, now);
    let auth = &h.iter().find(|(k, _)| k == "Authorization").unwrap().1;
    assert!(auth.contains("Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request"), "{auth}");
    assert!(auth.ends_with("Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"), "{auth}");
}

#[test]
fn sigv4_takes_service_region_and_token_from_the_request() {
    let now = chrono::Utc.with_ymd_and_hms(2015, 8, 30, 12, 36, 0).unwrap();
    let h = sigv4("GET", "https://ec2.eu-west-1.amazonaws.com/?Action=DescribeRegions&Version=2016-11-15", "K", "s", None, now).unwrap();
    assert!(h[1].1.contains("/20150830/eu-west-1/ec2/aws4_request") && h[1].1.contains("SignedHeaders=host;x-amz-date"));
    let iam = sigv4("GET", "https://iam.amazonaws.com/?Action=GetAccountSummary", "K", "s", Some("tok"), now).unwrap();
    assert!(iam[1].1.contains("/us-east-1/iam/aws4_request"));
    assert!(iam.iter().any(|(k, v)| k == "x-amz-security-token" && v == "tok"));
    assert!(sigv4("GET", "https://evil.example.com/", "K", "s", None, now).is_err());
}

#[test]
fn credentials_come_from_the_environment_then_the_profile_file() {
    let env = |k: &str| match k {
        "AWS_ACCESS_KEY_ID" => Some("A".to_string()),
        "AWS_SECRET_ACCESS_KEY" => Some("S".to_string()),
        "AWS_SESSION_TOKEN" => Some("T".to_string()),
        _ => None,
    };
    assert_eq!(load_credentials("default", &env, None).unwrap(), ("A".into(), "S".into(), Some("T".into())));
    let home = temp("home");
    std::fs::create_dir_all(home.join(".aws")).unwrap();
    std::fs::write(home.join(".aws/credentials"), "[audit]\naws_access_key_id = AK\naws_secret_access_key = SK\n").unwrap();
    assert_eq!(load_credentials("audit", &|_| None, Some(&home)).unwrap(), ("AK".into(), "SK".into(), None));
    let err = load_credentials("default", &|_| None, Some(&temp("empty"))).unwrap_err();
    assert!(err.contains("no AWS credentials"), "{err}");
}

#[test]
fn an_aws_scan_without_keys_opens_the_console_sign_in_page() {
    if std::env::var_os("AWS_ACCESS_KEY_ID").is_some() {
        return; // keys in the environment skip the sign-in page
    }
    let dir = temp("nokeys");
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let sink = seen.clone();
    // Cancelled from the start, so the page "opens" and the scan stops without waiting for a sign-in.
    let err = run(
        &aws::PACKAGE,
        RunOptions { out_dir: dir.join("o"), db_path: dir.join("p.db"), fixtures: None, now: chrono::Utc::now(), git_ref: "v0".into(),
            cancel: Arc::new(AtomicBool::new(true)), say: quiet(), connect: Some(aws::connect(Arc::new(move |u| sink.lock().unwrap().push(u.to_string())))) },
    )
    .err()
    .unwrap();
    assert!(err.contains("Cancelled"), "{err}");
    let urls = seen.lock().unwrap();
    let url = urls.first().expect("the sign-in page was opened");
    assert!(url.starts_with("https://us-east-1.signin.aws.amazon.com/v1/authorize?"), "{url}");
    for part in ["client_id=arn%3Aaws%3Asignin%3A%3A%3Adevtools%2Fsame-device", "code_challenge_method=SHA-256", "redirect_uri=http%3A%2F%2F127.0.0.1%3A", "%2Foauth%2Fcallback", "scope=openid"] {
        assert!(url.contains(part), "{part} missing from {url}");
    }
}

// ---------------- reading responses ----------------

#[test]
fn xml_becomes_plain_values() {
    let parse = |t: &str| parse_body(t).unwrap();
    let summary = parse("<R xmlns=\"https://iam.amazonaws.com/doc/2010-05-08/\"><GetAccountSummaryResult><SummaryMap><entry><key>AccountMFAEnabled</key><value>0</value></entry></SummaryMap></GetAccountSummaryResult></R>");
    assert_eq!(summary["GetAccountSummaryResult"]["SummaryMap"][0]["key"], "AccountMFAEnabled");
    let one = parse("<R><securityGroupInfo><item><groupId>sg-1</groupId><ipv6Ranges/></item></securityGroupInfo></R>");
    assert_eq!(one["securityGroupInfo"][0]["groupId"], "sg-1");
    assert_eq!(one["securityGroupInfo"][0]["ipv6Ranges"], "");
    assert_eq!(parse("{\"a\": 1}")["a"], 1);
    assert_eq!(parse("<R><a>1</a></R>")["a"], "1");
}

#[test]
fn entra_dates_with_odd_fractional_seconds_parse() {
    assert!(chrono::DateTime::parse_from_rfc3339("2024-01-01T00:00:00.5Z").is_ok());
    assert!(chrono::DateTime::parse_from_rfc3339("2024-01-01T00:00:00.1234567Z").is_ok());
}

// ---------------- signing in ----------------

#[test]
fn pkce_matches_the_rfc7636_vector() {
    assert_eq!(pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[test]
fn the_redirect_listener_takes_the_code_and_ignores_a_favicon_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = std::thread::spawn(move || {
        for path in ["/favicon.ico", "/?code=abc&state=xyz"] {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            let mut body = String::new();
            let _ = s.read_to_string(&mut body);
            if path.starts_with("/favicon") {
                assert!(body.starts_with("HTTP/1.1 404"));
            } else {
                assert!(body.contains("Signed in"));
            }
        }
    });
    let got = wait_for_redirect(&listener, std::time::Duration::from_secs(5), &AtomicBool::new(false)).unwrap();
    assert_eq!((got["code"].as_str(), got["state"].as_str()), ("abc", "xyz"));
    client.join().unwrap();
}

// ---------------- paging, against a local server ----------------

/// Serves the given JSON bodies in order, one per connection, and returns the base URL.
fn serve(pages: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for page in pages {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()).unwrap();
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn leaked(ds: Dataset, url: String) -> &'static [Dataset] {
    let url: &'static str = Box::leak(url.into_boxed_str());
    Box::leak(Box::new([Dataset { url, ..ds }]))
}

#[test]
fn a_google_page_token_collects_every_page() {
    let base = serve(vec![r#"{"items":[1,2],"nextPageToken":"t2"}"#.into(), r#"{"items":[3]}"#.into()]);
    let datasets = leaked(Dataset { name: "t", items_key: Some("items"), paging: Paging::PageToken, ..Dataset::BASE }, format!("{base}/list"));
    let mut api = api_for(datasets);
    assert_eq!(api.dataset(&datasets[0], &[]).unwrap(), serde_json::json!([1, 2, 3]));
}

#[test]
fn a_graph_next_link_collects_every_page() {
    let next = String::new();
    let _ = next;
    let listener_base = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        format!("http://127.0.0.1:{port}")
    };
    // Page one points at a second URL on the same server.
    let page1 = format!(r#"{{"value":[1,2],"@odata.nextLink":"{listener_base}/list?$skiptoken=abc"}}"#);
    let l = TcpListener::bind(listener_base.trim_start_matches("http://")).unwrap();
    std::thread::spawn(move || {
        for page in [page1, r#"{"value":[3]}"#.to_string()] {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()).unwrap();
        }
    });
    let datasets = leaked(Dataset { name: "t", items_key: Some("value"), paging: Paging::NextLink, ..Dataset::BASE }, format!("{listener_base}/list"));
    let mut api = api_for(datasets);
    assert_eq!(api.dataset(&datasets[0], &[]).unwrap(), serde_json::json!([1, 2, 3]));
}

// ---------------- the plain-language commands page ----------------

#[test]
fn commands_page_matches_the_code() {
    let path = root().join("COMMANDS.md");
    let want = docs::render();
    if std::env::var("UPDATE_COMMANDS").is_ok() {
        std::fs::write(&path, &want).unwrap();
    }
    let have = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(have == want, "posture/COMMANDS.md is out of date. Run: UPDATE_COMMANDS=1 cargo test commands_page");
}

// ---------------- the reader stays read-only ----------------

fn sample_db(name: &str) -> PathBuf {
    let path = temp(name).join("p.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE runs (run_id INTEGER PRIMARY KEY, package TEXT, mode TEXT, commit_hash TEXT, started_utc TEXT);
         CREATE TABLE checks (check_id TEXT PRIMARY KEY, title TEXT, doc_url TEXT);
         CREATE TABLE findings (run_id INTEGER, check_id TEXT, provider TEXT, priority TEXT, resource TEXT, evidence TEXT, command TEXT, source_url TEXT);
         CREATE TABLE check_controls (check_id TEXT, framework TEXT, version TEXT, control_id TEXT);
         CREATE TABLE errors (run_id INTEGER, label TEXT, message TEXT);
         INSERT INTO errors VALUES (1,'old','x'),(2,'gcp.firewalls[p]','403 Forbidden');
         CREATE TABLE coverage (run_id INTEGER, framework TEXT, version TEXT, control_id TEXT, check_ids TEXT);
         INSERT INTO runs VALUES (1,'checks.google','fixtures',NULL,'t'),(2,'checks.google','fixtures',NULL,'t'),(3,'checks.entra','fixtures',NULL,'t');
         INSERT INTO checks VALUES ('A','Check A','https://example.com/fix'),('B','Check B','');
         INSERT INTO findings VALUES (1,'A','google-cloud','P1','old',NULL,NULL,NULL),(2,'A','google-cloud','P1','new',NULL,NULL,NULL),
           (3,'B','entra','P2','x',NULL,NULL,NULL),(3,'B','entra','NR','unrated',NULL,NULL,NULL);
         INSERT INTO check_controls VALUES ('A','CIS GCP','4.0','3.6');
         INSERT INTO coverage VALUES (1,'CIS GCP','4.0','1','A'),(2,'CIS GCP','4.0','1','A'),(2,'CIS GCP','4.0','2','B');",
    )
    .unwrap();
    path
}

#[test]
fn reads_the_latest_run_of_each_package() {
    let d = load(&sample_db("read")).unwrap();
    let mut runs: Vec<_> = d.runs.iter().map(|r| r.run_id).collect();
    runs.sort();
    assert_eq!(runs, [2, 3]);
    let mut f: Vec<_> = d.findings.iter().map(|f| f.resource.clone().unwrap()).collect();
    f.sort();
    assert_eq!(f, ["new", "unrated", "x"]);
    assert_eq!(d.findings.iter().find(|f| f.check_id == "A").unwrap().title, "Check A");
    assert_eq!(d.coverage[0].checked, 2);
    assert_eq!(d.errors.len(), 1, "only the latest run's failed reads");
    assert_eq!(d.errors[0].label, "gcp.firewalls[p]");
    assert_eq!(d.findings.iter().find(|f| f.check_id == "A").unwrap().fix_url.as_deref(), Some("https://example.com/fix"));
}

#[test]
fn cannot_write_to_the_database_through_the_reader() {
    let db = Connection::open_with_flags(sample_db("write"), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    db.execute_batch("PRAGMA query_only = ON").unwrap();
    assert!(db.execute("DELETE FROM findings", []).is_err());
}

// ---------------- the app's own entry point ----------------

#[test]
fn sample_scans_run_through_the_provider_table() {
    let data = temp("sample");
    let fixtures = root().join("fixtures");
    let lines = Arc::new(Mutex::new(Vec::new()));
    for (id, expect) in [("google", 9usize), ("microsoft", 24), ("aws", 4)] {
        let provider = PROVIDERS.iter().find(|p| p.id == id).unwrap();
        let sink = lines.clone();
        let say: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |l| sink.lock().unwrap().push(l));
        let db = run_provider(provider, true, &data, Some(&fixtures), "0.0.0", Arc::new(AtomicBool::new(false)), say, Arc::new(|_| {})).unwrap();
        let d = load(&db).unwrap();
        let n = d.findings.iter().filter(|f| match id { "google" => f.provider.starts_with("google"), "microsoft" => f.provider == "entra" || f.provider == "azure", _ => f.provider == "aws" }).count();
        assert_eq!(n, expect, "{id}");
    }
    assert!(lines.lock().unwrap().iter().any(|l| l.contains("findings,")));
}

#[test]
fn cancel_stops_a_scan_before_it_reads_anything() {
    let dir = temp("cancel");
    let cancel = Arc::new(AtomicBool::new(true));
    let err = run(
        &google::PACKAGE,
        RunOptions { out_dir: dir.join("o"), db_path: dir.join("p.db"), fixtures: Some(root().join("fixtures/google")), now: chrono::Utc::now(),
            git_ref: "v0".into(), cancel, say: quiet(), connect: None },
    )
    .err()
    .unwrap();
    assert_eq!(err, "Cancelled.");
}

// ---------------- never let a partial read look like a clean result ----------------

fn source_with(roles: Option<&str>) -> Source {
    let dir = temp("roles");
    let fixtures = dir.join("fx");
    std::fs::create_dir_all(&fixtures).unwrap();
    if let Some(r) = roles {
        std::fs::write(fixtures.join("graph__myRoles.json"), r).unwrap();
    }
    Source { pkg: &microsoft::PACKAGE, api: None, log: Arc::new(CommandLog::new(&dir, Arc::new(|_| {})).unwrap()), fixtures: Some(fixtures),
        raw_dir: dir.join("raw"), errors: Default::default(), now: chrono::Utc::now(), cache: Default::default() }
}

#[test]
fn entra_needs_an_active_role_that_can_read_everything() {
    let ok = r#"[{"displayName":"Global Reader"}]"#;
    assert!(microsoft::PACKAGE.prepare.unwrap()(&mut source_with(Some(ok))).is_ok());
    assert!(microsoft::PACKAGE.prepare.unwrap()(&mut source_with(Some(r#"[{"displayName":"Global Administrator"},{"displayName":"Helpdesk Administrator"}]"#))).is_ok());
    // an expired or never-activated role simply is not in the list
    let none = microsoft::PACKAGE.prepare.unwrap()(&mut source_with(Some("[]"))).unwrap_err().0;
    assert!(none.contains("no active directory roles") && none.contains("Privileged Identity Management"), "{none}");
    let weak = microsoft::PACKAGE.prepare.unwrap()(&mut source_with(Some(r#"[{"displayName":"Helpdesk Administrator"}]"#))).unwrap_err().0;
    assert!(weak.contains("Helpdesk Administrator") && weak.contains("Global Reader"), "{weak}");
    // if the roles can't be read at all, stop too
    let unreadable = microsoft::PACKAGE.prepare.unwrap()(&mut source_with(None)).unwrap_err().0;
    assert!(unreadable.contains("stopped before reading anything"), "{unreadable}");
}

// ---------------- the report and its PDF ----------------

fn sample_report() -> report::Report {
    let data = temp("report");
    let fixtures = root().join("fixtures");
    let mut db = None;
    for p in PROVIDERS {
        let say: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
        db = Some(run_provider(p, true, &data, Some(&fixtures), "0.0.0", Arc::new(AtomicBool::new(false)), say, Arc::new(|_| {})).unwrap());
    }
    load(&db.unwrap()).unwrap().report.unwrap()
}

#[test]
fn the_report_ranks_level_1_first_and_says_what_it_is() {
    let r = sample_report();
    assert!(r.sample && !r.incomplete);
    assert_eq!(r.total, r.p1 + r.p2 + r.nr);
    assert!(r.headline.starts_with("ACTION NEEDED: "), "{}", r.headline);
    let ranks: Vec<u8> = r.findings.iter().map(|f| match f.finding.priority.as_str() { "P1" => 0, "P2" => 1, _ => 2 }).collect();
    assert!(ranks.windows(2).all(|w| w[0] <= w[1]), "Level 1 findings come before Level 2, then unrated");
    let counts: Vec<usize> = r.contributors.iter().filter(|c| c.priority == "P1").map(|c| c.count).collect();
    assert!(counts.windows(2).all(|w| w[0] >= w[1]), "biggest contributors first within a level");
    // Defender results carry Microsoft's severity in the evidence, and it never decides our rating: a
    // recommendation is rated through the NIST control it maps to, or not rated at all.
    let defender: Vec<_> = r.findings.iter().filter(|f| f.finding.check_id.starts_with("CX-AZ-DEF-")).collect();
    assert!(defender.iter().all(|f| f.finding.evidence.as_deref().unwrap().contains("Microsoft severity")));
    let rating = |id: &str| defender.iter().find(|f| f.finding.check_id == id).map(|f| f.finding.priority.clone());
    assert_eq!(rating("CX-AZ-DEF-AC6").as_deref(), Some("P2"), "AC-6 first appears in NIST's Moderate baseline");
    assert_eq!(rating("CX-AZ-DEF-CP9").as_deref(), Some("P1"), "CP-9 is in NIST's Low baseline");
    assert_eq!(rating("CX-AZ-DEF-001").as_deref(), Some("NR"), "a recommendation with no mapping is not rated");
}

#[test]
fn defender_recommendation_names_map_to_one_group_each() {
    assert_eq!(azure::defender_group("Storage account public access should be disallowed"), Some("AC22"));
    assert_eq!(azure::defender_group("  KEY VAULTS should have deletion protection enabled "), Some("CP9"));
    assert_eq!(azure::defender_group("Something Microsoft added last week"), None);
    // Pattern rules cover the long tail: package updates, private-link and logging recommendations.
    assert_eq!(azure::defender_group("Update zlib"), Some("SI2"));
    assert_eq!(azure::defender_group("Azure Cache for Redis should use private link"), Some("SC7"));
    assert_eq!(azure::defender_group("Diagnostic logs in Service Bus should be enabled"), Some("AU12"));
    assert_eq!(azure::defender_group("Transparent Data Encryption on SQL databases should be enabled"), Some("SC28"));
}

#[test]
fn azure_reuses_the_entra_sign_in_instead_of_opening_the_browser_again() {
    // A stand-in token endpoint: answers the refresh request with an access token.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let n = conn.read(&mut buf).unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let body = r#"{"access_token":"arm-token"}"#;
        write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        req
    });
    let token = refresh_access(&url, "client-1", "the-refresh-token", "https://management.azure.com/user_impersonation offline_access").unwrap();
    assert_eq!(token, "arm-token");
    let req = server.join().unwrap();
    assert!(req.contains("grant_type=refresh_token") && req.contains("refresh_token=the-refresh-token") && req.contains("management.azure.com"), "{req}");
    // A refusal comes back as a readable error, which is what sends the scan to the browser instead.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = conn.read(&mut buf).unwrap();
        let body = r#"{"error":"invalid_grant","error_description":"AADSTS65001: consent required\r\nTrace"}"#;
        write!(conn, "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    assert!(refresh_access(&url, "client-1", "x", "s").unwrap_err().0.contains("AADSTS65001"));
}

#[test]
fn an_unreadable_part_makes_the_headline_say_incomplete() {
    let mut data = load(&{
        let d = temp("incomplete");
        let say: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
        run_provider(&PROVIDERS[2], true, &d, Some(&root().join("fixtures")), "0.0.0", Arc::new(AtomicBool::new(false)), say, Arc::new(|_| {})).unwrap()
    }).unwrap();
    data.errors.push(ReadError { label: "azure.key_vaults[x]".into(), message: "HTTP 403".into() });
    let r = report::build(&data);
    assert!(r.incomplete && r.tone != "ok" && r.headline.starts_with("INCOMPLETE SCAN: 1 read failed"), "{}", r.headline);
}

#[test]
fn control_numbers_sort_as_numbers() {
    let mut v = vec!["CIS GCP 4.0 3.10", "CIS GCP 4.0 3.6", "CIS GCP 4.0 1.4"];
    v.sort_by(|a, b| report::natural_cmp(a, b));
    assert_eq!(v, ["CIS GCP 4.0 1.4", "CIS GCP 4.0 3.6", "CIS GCP 4.0 3.10"]);
}

#[test]
fn the_pdf_is_written_in_rust() {
    let r = sample_report();
    let bytes = report::pdf(&r, "9.9.9", chrono::Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.len() > 5_000);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("https://learn.microsoft.com"), "links to the vendor fix pages are in the file");
    if let Ok(path) = std::env::var("PDF_OUT") {
        std::fs::write(path, &bytes).unwrap();
    }
}

#[test]
fn an_api_that_is_switched_off_in_a_project_is_nothing_to_check_not_an_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for body in [r#"{"error":{"code":403,"message":"Compute Engine API has not been used in project p before","details":[{"reason":"SERVICE_DISABLED"}]}}"#,
                     r#"{"error":{"code":403,"message":"Required permission denied"}}"#] {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            write!(s, "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let datasets = leaked(Dataset { name: "t", ..Dataset::BASE }, format!("http://127.0.0.1:{port}/x"));
    let mut api = api_for(datasets);
    let off = api.dataset(&datasets[0], &[]).unwrap_err().0;
    assert!(off.starts_with("HTTP 403 (API not enabled)"), "{off}");
    // A permission problem keeps its plain message, so it still fails the scan.
    let denied = api.dataset(&datasets[0], &[]).unwrap_err().0;
    assert!(denied.starts_with("HTTP 403:"), "{denied}");
}

#[test]
fn the_aws_sign_in_proves_it_holds_its_key_with_a_dpop_token() {
    use base64::Engine;
    use p256::ecdsa::{signature::Verifier, Signature, SigningKey};
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let key = SigningKey::from_bytes((&[7u8; 32]).into()).unwrap();
    let jwt = super::auth::dpop_proof(&key, "https://us-east-1.signin.aws.amazon.com/v1/token");
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let header: serde_json::Value = serde_json::from_slice(&b64.decode(parts[0]).unwrap()).unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&b64.decode(parts[1]).unwrap()).unwrap();
    assert_eq!((header["typ"].as_str(), header["alg"].as_str(), header["jwk"]["crv"].as_str()), (Some("dpop+jwt"), Some("ES256"), Some("P-256")));
    assert_eq!((payload["htm"].as_str(), payload["htu"].as_str()), (Some("POST"), Some("https://us-east-1.signin.aws.amazon.com/v1/token")));
    assert!(payload["jti"].as_str().is_some_and(|j| !j.is_empty()) && payload["iat"].as_i64().is_some());
    // The signature is the 64-byte ES256 form and checks out against the public key in the header.
    let sig = Signature::from_slice(&b64.decode(parts[2]).unwrap()).unwrap();
    key.verifying_key().verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig).unwrap();
}

#[test]
fn a_downloaded_workspace_client_is_read_and_checked() {
    let ok = r#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","project_id":"p","client_secret":"s3cret","redirect_uris":["http://localhost"]}}"#;
    let c = google::parse_client(ok).unwrap();
    assert_eq!((c.id.as_str(), c.secret.as_str()), ("123-abc.apps.googleusercontent.com", "s3cret"));
    // A web client, a service account key and plain text are each refused with a reason the person can act on.
    assert!(google::parse_client(r#"{"web":{"client_id":"1.apps.googleusercontent.com","client_secret":"x"}}"#).err().unwrap().contains("Desktop app"));
    assert!(google::parse_client(r#"{"type":"service_account","private_key":"x"}"#).err().unwrap().contains("Desktop app"));
    assert!(google::parse_client("not json").is_err());
    assert!(google::parse_client(r#"{"installed":{"client_id":"nope","client_secret":"x"}}"#).is_err());
}

#[test]
fn a_disabled_api_in_the_billing_project_is_an_error_not_an_empty_result() {
    let scanned = vec![("project".to_string(), "gam-project".to_string())];
    let mine = "HTTP 403 (API not enabled): Compute Engine API has not been used in project gam-project before or it is disabled";
    let billing = "HTTP 403 (API not enabled): Cloud Resource Manager API has not been used in project 698323588977 before or it is disabled";
    assert!(super::engine::disabled_in_scanned_project(mine, &scanned));
    // Naming some other project means nothing was read for this one; and a list with no scope is never "empty".
    assert!(!super::engine::disabled_in_scanned_project(billing, &scanned));
    assert!(!super::engine::disabled_in_scanned_project(billing, &[]));
    assert!(!super::engine::disabled_in_scanned_project("HTTP 403: permission denied for gam-project", &scanned));
}
