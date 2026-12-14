//! AWS: the requests this package can send, and the checks.
//!
//! Every request is a GET to an AWS query API with a fixed Action, signed with your read-only credentials
//! (SigV4). The request guard allows only the Actions declared here, so a Delete or Modify action is refused
//! before it is sent even though it shares the address. No AWS CLI and no SDK.
//!
//! Sign-in: the AWS console's own sign-in page opens in your browser (the same flow as `aws login`), and the scan
//! signs with the short-lived keys that returns. Keys in AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY (and
//! AWS_SESSION_TOKEN) in the environment are used instead when present. Use a read-only identity (SecurityAudit is enough).

use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

use super::auth::{aws_browser_login, load_credentials, sigv4};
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

/// Signs in through the browser, like `aws login`, and returns the connection a live scan uses. Keys already in the
/// environment (AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY) are used instead, for people who work with keys.
pub fn connect(open: Arc<dyn Fn(&str) + Send + Sync>) -> Connect {
    Box::new(move |log, cancel| {
        if let Ok((key, secret, token)) = load_credentials("default", &|k| std::env::var(k).ok(), None) {
            log.say("Using the AWS keys in this app's environment (no sign-in page).".into());
            let auth: Auth = Box::new(move |method, url| sigv4(method, url, &key, &secret, token.as_deref(), chrono::Utc::now()));
            return Ok(Api::new(log, auth, cancel));
        }
        let mut session = aws_browser_login(&log, &*open, &cancel, Duration::from_secs(300))?;
        log.say(match &session.account {
            Some(a) => format!("Signed in to AWS account {a}."),
            None => "Signed in to AWS.".into(),
        });
        let auth: Auth = Box::new(move |method, url| {
            session.renew()?;
            sigv4(method, url, &session.key, &session.secret, Some(&session.token), chrono::Utc::now())
        });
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
    refs: &[catalog::AWS_2_4],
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
    refs: &[catalog::AWS_2_3],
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
