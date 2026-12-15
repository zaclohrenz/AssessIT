//! AWS: the requests this package can send, and the checks.
//!
//! Every request is a GET to an AWS query API with a fixed Action, signed with your read-only credentials
//! (SigV4). The request guard allows only the Actions declared here, so a Delete or Modify action is refused
//! before it is sent even though it shares the address. No AWS CLI and no SDK.
//!
//! Sign-in: AWS has no browser sign-in for third-party tools, so the person creates a read-only IAM user and an access
//! key for it, once (the setup window walks them through it). The key is kept in a file only you can read, the way the AWS CLI keeps its own.
//! Keys in AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY (and AWS_SESSION_TOKEN) in the environment are used instead when
//! present. `iam_policy()` writes the exact permissions the scan needs, from the requests declared below.

use serde_json::Value;
use std::path::{Path, PathBuf};

use super::auth::{load_credentials, sigv4};
use super::catalog;
use super::engine::*;
use super::{arr, text};

const ADMIN_PORTS: [i64; 2] = [22, 3389];

pub const DATASETS: &[Dataset] = &[
    Dataset { name: "aws.account_summary", url: "https://iam.amazonaws.com/", pin_params: true,
        params: &[("Action", "GetAccountSummary"), ("Version", "2010-05-08")],
        doc: "IAM GetAccountSummary: counts such as root MFA and root access keys, no user data", ..Dataset::BASE },
    Dataset { name: "aws.regions", url: "https://ec2.us-east-1.amazonaws.com/", items_key: Some("regionInfo"), paging: Paging::NextToken, pin_params: true,
        params: &[("Action", "DescribeRegions"), ("Version", "2016-11-15")],
        doc: "EC2 DescribeRegions: the regions enabled for the account", ..Dataset::BASE },
    Dataset { name: "aws.security_groups", scope: "region", url: "https://ec2.{region}.amazonaws.com/", items_key: Some("securityGroupInfo"), paging: Paging::NextToken, pin_params: true,
        params: &[("Action", "DescribeSecurityGroups"), ("Version", "2016-11-15"), ("MaxResults", "1000")],
        doc: "EC2 DescribeSecurityGroups, one region", ..Dataset::BASE },
];

pub static PACKAGE: Package = Package {
    package: "checks.aws",
    providers: &["aws"],
    datasets: DATASETS,
    scopes: &[
        ScopeKind::ROOT,
        ScopeKind { name: "region", parent: Some("tenant"), dataset: Some("aws.regions"), key: Some("region"), pick: |r| text(r, "regionName") },
    ],
    checks: CHECKS,
    prepare: None,
};

/// The access key the person created for AssessIT.
#[derive(Clone)]
pub struct AwsKey {
    pub id: String,
    pub secret: String,
}

/// Reads the CSV AWS offers to download when an access key is created ("Access key ID,Secret access key").
pub fn parse_access_key_csv(text: &str) -> Result<AwsKey, String> {
    let clean = |s: &str| s.trim().trim_matches('"').trim().to_string();
    let mut lines = text.trim_start_matches('\u{feff}').lines().filter(|l| !l.trim().is_empty());
    let (Some(head), Some(row)) = (lines.next(), lines.next()) else {
        return Err("That file has no access key in it. Download the .csv file AWS offers when the key is created.".into());
    };
    let head: Vec<String> = head.split(',').map(|h| clean(h).to_lowercase()).collect();
    let row: Vec<String> = row.split(',').map(clean).collect();
    let at = |name: &str| head.iter().position(|h| h == name).and_then(|i| row.get(i)).cloned();
    match (at("access key id"), at("secret access key")) {
        (Some(id), Some(secret)) if id.len() == 20 && id.chars().all(|c| c.is_ascii_alphanumeric()) && secret.len() == 40 => Ok(AwsKey { id, secret }),
        _ => Err("That file doesn't look like an AWS access key download (it needs an \"Access key ID\" and a \"Secret access key\" column).".into()),
    }
}

/// The IAM policy the scan needs, written from the requests this package declares: one allowed action per request
/// (the service is the start of the address, the action is the request's Action). Nothing else is allowed.
pub fn iam_policy() -> String {
    let mut actions: Vec<String> = DATASETS.iter().filter_map(|d| {
        let service = d.url.strip_prefix("https://")?.split('.').next()?;
        let action = d.params.iter().find(|(k, _)| *k == "Action")?.1;
        Some(format!("{service}:{action}"))
    }).collect();
    actions.sort();
    actions.dedup();
    serde_json::to_string_pretty(&serde_json::json!({
        "Version": "2012-10-17",
        "Statement": [{ "Effect": "Allow", "Action": actions, "Resource": "*" }],
    })).unwrap_or_default()
}

fn key_path(data: &Path) -> PathBuf {
    data.join("aws_credentials")
}

/// Saves the key the way the AWS CLI keeps its own (a `[default]` profile in a file only you can read). The file is
/// created with those permissions from the start, so it is never readable by anyone else, even briefly.
pub fn save_key(data: &Path, key: &AwsKey) -> Result<(), String> {
    use std::io::Write;
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(key_path(data)).map_err(|e| format!("Couldn't save the key: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    write!(file, "[default]\naws_access_key_id = {}\naws_secret_access_key = {}\n", key.id, key.secret).map_err(|e| format!("Couldn't save the key: {e}"))
}

/// The saved key, if there is one.
pub fn read_key(data: &Path) -> Option<AwsKey> {
    let text = std::fs::read_to_string(key_path(data)).ok()?;
    let value = |name: &str| text.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == name).map(|(_, v)| v.trim().to_string()));
    Some(AwsKey { id: value("aws_access_key_id")?, secret: value("aws_secret_access_key")? })
}

pub fn forget_key(data: &Path) {
    let _ = std::fs::remove_file(key_path(data));
}

/// The connection a live scan uses: keys in the environment if present, else the key the person added.
pub fn connect(stored: Option<AwsKey>) -> Connect {
    Box::new(move |log, cancel| {
        let (key, secret, token) = if let Ok(c) = load_credentials("default", &|k| std::env::var(k).ok(), None) {
            log.say("Using the AWS keys in this app's environment.".into());
            c
        } else if let Some(k) = &stored {
            (k.id.clone(), k.secret.clone(), None)
        } else {
            return Err(SourceError("No AWS access key has been added. Add one in the AWS setup window, then scan again.".into()));
        };
        let auth: Auth = Box::new(move |method, url| sigv4(method, url, &key, &secret, token.as_deref(), chrono::Utc::now()));
        Ok(Api::new(log, auth, cancel))
    })
}

// ---------------- helpers ----------------

/// GetAccountSummary returns a list of key/value entries. The number for `key`, or 0.
fn summary_value(summary: &Value, key: &str) -> i64 {
    arr(summary, "SummaryMap").iter().find(|e| text(e, "key").as_deref() == Some(key)).and_then(|e| text(e, "value")).and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// The admin ports one security-group rule opens. Protocol -1 means every port.
fn admin_ports_open(permission: &Value) -> Vec<i64> {
    let proto = text(permission, "ipProtocol").unwrap_or_default();
    if proto == "-1" {
        return ADMIN_PORTS.to_vec();
    }
    if proto != "tcp" {
        return vec![];
    }
    let num = |k: &str| text(permission, k).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let (lo, hi) = (num("fromPort"), num("toPort"));
    ADMIN_PORTS.iter().copied().filter(|p| lo <= *p && *p <= hi).collect()
}

fn open_to_internet(permission: &Value) -> Vec<String> {
    let v4 = arr(permission, "ipRanges").into_iter().filter_map(|r| text(&r, "cidrIp"));
    let v6 = arr(permission, "ipv6Ranges").into_iter().filter_map(|r| text(&r, "cidrIpv6"));
    v4.chain(v6).filter(|c| c == "0.0.0.0/0" || c == "::/0").collect()
}

fn list_repr(items: &[i64]) -> String {
    format!("[{}]", items.iter().map(i64::to_string).collect::<Vec<_>>().join(", "))
}

// ---------------- the checks ----------------

pub const CHECKS: &[Check] = &[ROOT_MFA, ROOT_ACCESS_KEY, SG_ADMIN_PORTS];

const ROOT_MFA: Check = Check {
    id: "CX-AWS-IAM-001", title: "Root user has no MFA device",
    provider: "aws", scope: "tenant",
    refs: &[catalog::AWS_2_5],
    doc: "https://docs.aws.amazon.com/IAM/latest/UserGuide/enable-mfa-for-root.html", origin: "CIS",
    description: "Root user has no MFA device.\n\nWhat it tests: IAM's account summary says whether multi-factor authentication is enabled for the root user.\nWhy it matters: the root user can do everything in the account and cannot be limited by policy. A stolen password is enough without MFA.\nHow to fix: sign in as root and register a hardware or virtual MFA device.\nCIS AWS 6.0 2.4.",
    reads: &["aws.account_summary"], file: file!(), line: line!(), run: root_mfa,
};
fn root_mfa(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let summary = ctx.get("aws.account_summary")?;
    Ok(if summary_value(&summary, "AccountMFAEnabled") == 0 { vec![ctx.fail("AccountMFAEnabled is 0 for the root user")] } else { vec![] })
}

const ROOT_ACCESS_KEY: Check = Check {
    id: "CX-AWS-IAM-002", title: "Root user has an access key",
    provider: "aws", scope: "tenant",
    refs: &[catalog::AWS_2_4],
    doc: "https://docs.aws.amazon.com/IAM/latest/UserGuide/id_root-user_manage_delete-key.html", origin: "CIS",
    description: "Root user has an access key.\n\nWhat it tests: IAM's account summary counts access keys that belong to the root user.\nWhy it matters: a root access key is full control of the account in one string, and it does not expire.\nHow to fix: delete the root access keys and use an IAM role or user for programmatic access.\nCIS AWS 6.0 2.3.",
    reads: &["aws.account_summary"], file: file!(), line: line!(), run: root_access_key,
};
fn root_access_key(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let summary = ctx.get("aws.account_summary")?;
    let count = summary_value(&summary, "AccountAccessKeysPresent");
    Ok(if count > 0 { vec![ctx.fail(format!("AccountAccessKeysPresent is {count} for the root user"))] } else { vec![] })
}

const SG_ADMIN_PORTS: Check = Check {
    id: "CX-AWS-EC2-001", title: "Security group opens admin ports (22 or 3389) to the internet",
    provider: "aws", scope: "region",
    refs: &[catalog::AWS_6_3, catalog::AWS_6_4],
    doc: "https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/changing-security-group.html", origin: "CIS",
    description: "Security group opens SSH (22) or RDP (3389) to the internet.\n\nWhat it tests: ingress rules whose source includes 0.0.0.0/0 or ::/0 and whose ports include an admin port, or all ports.\nWhy it matters: admin ports open to the internet are the first thing scanners and password attacks try.\nHow to fix: restrict the source to known networks, or use Session Manager or a bastion host.\nCIS AWS 6.0 6.3 (IPv4) and 6.4 (IPv6).",
    reads: &["aws.security_groups"], file: file!(), line: line!(), run: sg_admin_ports,
};
fn sg_admin_ports(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let groups = ctx.get("aws.security_groups")?;
    let mut results = Vec::new();
    for group in arr(&groups, "") {
        for permission in arr(&group, "ipPermissions") {
            let (sources, ports) = (open_to_internet(&permission), admin_ports_open(&permission));
            if !sources.is_empty() && !ports.is_empty() {
                results.push(ctx.fail_on(
                    format!("ports {} open from {}", list_repr(&ports), sources.join(", ")),
                    format!("{}/{} ({})", ctx.resource, text(&group, "groupId").unwrap_or_default(), text(&group, "groupName").unwrap_or_default()),
                ));
            }
        }
    }
    Ok(results)
}
