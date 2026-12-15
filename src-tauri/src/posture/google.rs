//! Google Cloud and Google Workspace: the requests this package can send, how checks scope, and the checks.
//!
//! Every request is declared in DATASETS below. The request guard is built from that list, so the tool can
//! send only what is declared here. Each check sits next to its CHECK entry; the link on every finding
//! points at that entry.
//!
//! Sign-in: your browser opens Google's consent page (the scopes in WORKSPACE_SCOPES). The code comes back to a listener
//! on 127.0.0.1 on this machine. No gcloud, no stored credentials.

use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::auth::{oauth_browser_login, post_form, Login};
use super::catalog;
use super::engine::*;
use super::{arr, strs, summarise};

const MIN_SUPER_ADMINS: usize = 2;
const MAX_SUPER_ADMINS: usize = 4;
const PUBLIC_MEMBERS: [&str; 2] = ["allUsers", "allAuthenticatedUsers"];
const ADMIN_PORTS: [i64; 2] = [22, 3389];

const WORKSPACE_USERS_URL: &str = "https://admin.googleapis.com/admin/directory/v1/users";
const PROJECTS_URL: &str = "https://cloudresourcemanager.googleapis.com/v1/projects";
const IAM_POLICY_URL: &str = "https://cloudresourcemanager.googleapis.com/v1/projects/{project}:getIamPolicy";
const FIREWALLS_URL: &str = "https://compute.googleapis.com/compute/v1/projects/{project}/global/firewalls";
const SERVICE_ACCOUNTS_URL: &str = "https://iam.googleapis.com/v1/projects/{project}/serviceAccounts";
const SA_KEYS_URL: &str = "https://iam.googleapis.com/v1/projects/{project}/serviceAccounts/{service_account}/keys";
const BUCKETS_URL: &str = "https://storage.googleapis.com/storage/v1/b";
const BUCKET_URL: &str = "https://storage.googleapis.com/storage/v1/b/{bucket}";
const BUCKET_IAM_URL: &str = "https://storage.googleapis.com/storage/v1/b/{bucket}/iam";

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
// Nothing is in the source. A build can carry a client from the environment variables ASSESSIT_GOOGLE_CLIENT_ID and
// ASSESSIT_GOOGLE_CLIENT_SECRET (see CONTRIBUTING.md); that client is accepted only for the cloud-platform scope.
// Otherwise (or to check Workspace as well) the person creates a Desktop app client in their own Google Cloud project
// (the setup window walks them through it) and the scan signs in with that.
const BUILTIN_ID: Option<&str> = option_env!("ASSESSIT_GOOGLE_CLIENT_ID");
const BUILTIN_SECRET: Option<&str> = option_env!("ASSESSIT_GOOGLE_CLIENT_SECRET");

/// Whether this build carries a built-in Google client.
pub fn has_builtin_client() -> bool {
    BUILTIN_ID.is_some_and(|c| !c.is_empty()) && BUILTIN_SECRET.is_some_and(|c| !c.is_empty())
}
// cloud-platform is requested because Compute, IAM and Cloud Storage refuse cloud-platform.read-only for the calls the
// scan makes ("insufficient authentication scopes"), and IAM offers no narrower scope. The token can therefore
// write; the tool does not: only the GET requests declared in DATASETS (and one POST that reads IAM policy) can leave
// it, and what the signed-in account may do is limited by its own roles. The read-only directory scope adds Workspace.
pub const CLOUD_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform";
pub const WORKSPACE_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/admin.directory.user.readonly";

/// A Desktop OAuth client the person created for Workspace: the ID and secret from the JSON Google lets them download.
#[derive(Clone)]
pub struct WorkspaceClient {
    pub id: String,
    pub secret: String,
}

/// Reads the downloaded client JSON ({"installed": {"client_id", "client_secret"}}).
pub fn parse_client(json: &str) -> Result<WorkspaceClient, String> {
    let v: Value = serde_json::from_str(json).map_err(|_| "That isn't a JSON file.".to_string())?;
    let c = v.get("installed").ok_or("This is not a Desktop app client. Create the client with the type \"Desktop app\" and download it again.")?;
    let get = |k: &str| c.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
    match (get("client_id"), get("client_secret")) {
        (Some(id), Some(secret)) if id.ends_with(".apps.googleusercontent.com") => Ok(WorkspaceClient { id, secret }),
        _ => Err("The file has no client ID and secret. Download the client's JSON again from the Credentials page.".into()),
    }
}

pub const DATASETS: &[Dataset] = &[
    Dataset { name: "gcp.projects", url: PROJECTS_URL, items_key: Some("projects"), paging: Paging::PageToken,
        doc: "Resource Manager projects.list", ..Dataset::BASE },
    Dataset { name: "gcp.project_iam", scope: "project", url: IAM_POLICY_URL, method: "POST", post_body: true,
        doc: "Resource Manager projects.getIamPolicy (read-only, POST because it takes a body)", ..Dataset::BASE },
    Dataset { name: "gcp.firewalls", scope: "project", url: FIREWALLS_URL, items_key: Some("items"), paging: Paging::PageToken,
        doc: "Compute firewalls.list", ..Dataset::BASE },
    Dataset { name: "gcp.service_accounts", scope: "project", url: SERVICE_ACCOUNTS_URL, items_key: Some("accounts"), paging: Paging::PageToken,
        doc: "IAM serviceAccounts.list", ..Dataset::BASE },
    Dataset { name: "gcp.sa_keys", scope: "service_account", url: SA_KEYS_URL, items_key: Some("keys"), paging: Paging::PageToken,
        params: &[("keyTypes", "USER_MANAGED")], doc: "IAM serviceAccounts.keys.list, user-managed only", ..Dataset::BASE },
    Dataset { name: "gcp.buckets", scope: "project", url: BUCKETS_URL, items_key: Some("items"), paging: Paging::PageToken,
        params: &[("project", "{project}")], doc: "Cloud Storage buckets.list", ..Dataset::BASE },
    Dataset { name: "gcp.bucket", scope: "bucket", url: BUCKET_URL, doc: "Cloud Storage buckets.get", ..Dataset::BASE },
    Dataset { name: "gcp.bucket_iam", scope: "bucket", url: BUCKET_IAM_URL, doc: "Cloud Storage buckets.getIamPolicy", ..Dataset::BASE },
    Dataset { name: "workspace.users", url: WORKSPACE_USERS_URL, items_key: Some("users"), paging: Paging::PageToken,
        params: &[("customer", "my_customer"), ("maxResults", "500"), ("projection", "full")],
        doc: "Admin SDK Directory users.list for the whole customer (only with a Workspace client added)", ..Dataset::BASE },
];

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(String::from)
}

const SCOPES_LIST: &[ScopeKind] = &[
    ScopeKind::ROOT,
    ScopeKind { name: "project", parent: Some("tenant"), dataset: Some("gcp.projects"), key: Some("project"),
        pick: |r| if r.get("lifecycleState").and_then(Value::as_str) == Some("ACTIVE") { text(r, "projectId") } else { None } },
    ScopeKind { name: "service_account", parent: Some("project"), dataset: Some("gcp.service_accounts"), key: Some("service_account"),
        pick: |r| text(r, "email") },
    ScopeKind { name: "bucket", parent: Some("project"), dataset: Some("gcp.buckets"), key: Some("bucket"),
        pick: |r| text(r, "name") },
];

pub static PACKAGE: Package = Package {
    package: "checks.google",
    providers: &["google-cloud", "google-workspace"],
    datasets: DATASETS,
    scopes: SCOPES_LIST,
    checks: CHECKS,
    prepare: Some(prepare),
};

/// Billing project for API calls: the first ACTIVE project.
fn prepare(source: &mut Source) -> Result<(), SourceError> {
    let ds = source.dataset("gcp.projects");
    let projects = source.fetch(ds, &[])?;
    let id = arr(&projects, "").iter().find(|p| p.get("lifecycleState").and_then(Value::as_str) == Some("ACTIVE")).and_then(|p| text(p, "projectId"));
    if let (Some(id), Some(api)) = (id, source.api.as_mut()) {
        api.extra_headers.push(("x-goog-user-project".into(), id));
    }
    Ok(())
}

/// Signs in through the browser and returns the connection a live scan uses.
pub fn connect(open: Arc<dyn Fn(&str) + Send + Sync>, workspace: Option<WorkspaceClient>) -> Connect {
    Box::new(move |log, cancel| {
        let (client_id, client_secret, scope) = match (&workspace, BUILTIN_ID, BUILTIN_SECRET) {
            (Some(c), _, _) => (c.id.clone(), c.secret.clone(), WORKSPACE_SCOPES),
            (None, Some(id), Some(secret)) if !id.is_empty() && !secret.is_empty() => {
                log.say("Google Workspace is not checked: no sign-in client of your own has been added.".into());
                (id.to_string(), secret.to_string(), CLOUD_SCOPES)
            }
            _ => return Err(SourceError("No Google sign-in client has been added. Add one in the Google setup window, then scan again.".into())),
        };
        let login = Login { authorize_url: AUTH_URL, token_url: TOKEN_URL, client_id: &client_id, scope,
            client_secret: Some(&client_secret), extra: &[("access_type", "offline"), ("prompt", "select_account consent")] };
        let tok = oauth_browser_login(&login, &log, &*open, &cancel, Duration::from_secs(300))?;
        let mut access = tok["access_token"].as_str().unwrap_or("").to_string();
        let refresh = tok.get("refresh_token").and_then(Value::as_str).map(String::from);
        let lifetime = |t: &Value| Duration::from_secs(t.get("expires_in").and_then(Value::as_u64).unwrap_or(3600).saturating_sub(120));
        let mut expires = Instant::now() + lifetime(&tok);
        let auth: Auth = Box::new(move |_, _| {
            if Instant::now() >= expires {
                let Some(r) = &refresh else {
                    return Err(SourceError("access token expired and no refresh token was issued; run the scan again".into()));
                };
                let t = post_form(TOKEN_URL, &[("grant_type", "refresh_token".into()), ("refresh_token", r.clone()),
                    ("client_id", client_id.clone()), ("client_secret", client_secret.clone())])?;
                access = t.get("access_token").and_then(Value::as_str)
                    .ok_or_else(|| SourceError("token refresh failed".into()))?.to_string();
                expires = Instant::now() + lifetime(&t);
            }
            Ok(vec![("Authorization".into(), format!("Bearer {access}")), ("Accept".into(), "application/json".into())])
        });
        let mut api = Api::new(log, auth, cancel);
        if workspace.is_some() {
            api.capabilities.push("workspace".into());
        }
        Ok(api)
    })
}

// ---------------- helpers ----------------

/// The admin ports a firewall rule's allowed list opens, sorted.
fn admin_ports_open(allowed: &Value) -> Vec<i64> {
    let mut hits = std::collections::BTreeSet::new();
    for entry in arr(allowed, "") {
        let proto = entry.get("IPProtocol").and_then(Value::as_str);
        if proto != Some("tcp") && proto != Some("all") {
            continue;
        }
        let ports = strs(&entry, "ports");
        if ports.is_empty() {
            hits.extend(ADMIN_PORTS);
            continue;
        }
        for spec in ports {
            let (lo, hi) = match spec.split_once('-') {
                Some((a, b)) => (a.parse().unwrap_or(0), b.parse().unwrap_or(-1)),
                None => {
                    let p: i64 = spec.parse().unwrap_or(-1);
                    (p, p)
                }
            };
            hits.extend(ADMIN_PORTS.iter().copied().filter(|p| lo <= *p && *p <= hi));
        }
    }
    hits.into_iter().collect()
}

fn list_repr(items: &[i64]) -> String {
    format!("[{}]", items.iter().map(i64::to_string).collect::<Vec<_>>().join(", "))
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

// ---------------- the checks ----------------

pub const CHECKS: &[Check] = &[
    FIREWALL_ADMIN_PORTS, PROJECT_PUBLIC_IAM, PROJECT_PRIMITIVE_ROLES, BUCKET_PUBLIC, BUCKET_PAP, SA_USER_KEYS,
    SUPER_ADMIN_COUNT, ADMIN_2SV, USER_2SV,
];

const FIREWALL_ADMIN_PORTS: Check = Check {
    id: "CX-GCP-FW-001", title: "Firewall rule opens admin ports (22 or 3389) to 0.0.0.0/0",
    provider: "google-cloud", scope: "project",
    refs: &[catalog::GCP_3_6, catalog::GCP_3_7],
    doc: "https://docs.cloud.google.com/firewall/docs/using-firewalls", origin: "CIS",
    description: "Firewall rule opens SSH (22) or RDP (3389) to 0.0.0.0/0.\n\nWhat it tests: enabled ingress rules whose source range includes the whole internet and whose\nallowed ports include an admin port.\nWhy it matters: admin ports open to the internet are the first thing scanners and password attacks target.\nHow to fix: restrict the source range to known networks, or use IAP or a bastion host.\nCIS GCP 4.0 3.6 (SSH) and 3.7 (RDP).",
    reads: &["gcp.firewalls"], file: file!(), line: line!(), run: firewall_admin_ports,
};
fn firewall_admin_ports(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let rules = ctx.get("gcp.firewalls")?;
    let mut results = Vec::new();
    for rule in arr(&rules, "") {
        let direction = rule.get("direction").and_then(Value::as_str).unwrap_or("INGRESS");
        if direction != "INGRESS" || flag(&rule, "disabled") {
            continue;
        }
        if !strs(&rule, "sourceRanges").iter().any(|r| r == "0.0.0.0/0") {
            continue;
        }
        let ports = admin_ports_open(rule.get("allowed").unwrap_or(&Value::Null));
        if !ports.is_empty() {
            let name = text(&rule, "name").unwrap_or_default();
            results.push(ctx.fail_on(format!("ports {} open from 0.0.0.0/0", list_repr(&ports)), format!("{}/{name}", ctx.resource)));
        }
    }
    Ok(results)
}

const PROJECT_PUBLIC_IAM: Check = Check {
    id: "CX-GCP-IAM-001", title: "Project grants a role to allUsers or allAuthenticatedUsers",
    provider: "google-cloud", scope: "project", refs: &[catalog::NIST_AC_22], doc: "https://docs.cloud.google.com/iam/docs/granting-changing-revoking-access", origin: "own",
    description: "Project grants a role to allUsers or allAuthenticatedUsers.\n\nWhat it tests: every IAM binding on the project, for the two public principals.\nWhy it matters: allUsers means anyone on the internet. allAuthenticatedUsers means any Google account.\nHow to fix: remove the public member from the binding and grant the role to named groups instead.",
    reads: &["gcp.project_iam"], file: file!(), line: line!(), run: project_public_iam,
};
fn project_public_iam(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let policy = ctx.get("gcp.project_iam")?;
    let mut results = Vec::new();
    for binding in arr(&policy, "bindings") {
        let public: Vec<String> = strs(&binding, "members").into_iter().filter(|m| PUBLIC_MEMBERS.contains(&m.as_str())).collect();
        if !public.is_empty() {
            results.push(ctx.fail(format!("{} granted to {}", text(&binding, "role").unwrap_or_default(), public.join(", "))));
        }
    }
    Ok(results)
}

const PROJECT_PRIMITIVE_ROLES: Check = Check {
    id: "CX-GCP-IAM-002", title: "Primitive role (Owner or Editor) granted on a project",
    provider: "google-cloud", scope: "project", refs: &[catalog::NIST_AC_6], doc: "https://docs.cloud.google.com/iam/docs/roles-overview", origin: "own",
    description: "Primitive role (Owner or Editor) granted on a project.\n\nWhat it tests: bindings that grant roles/owner or roles/editor on the project.\nWhy it matters: primitive roles are broad, and they include permissions on every resource in the project.\nHow to fix: grant predefined roles for the job the principal does.",
    reads: &["gcp.project_iam"], file: file!(), line: line!(), run: project_primitive_roles,
};
fn project_primitive_roles(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let policy = ctx.get("gcp.project_iam")?;
    let mut results = Vec::new();
    for binding in arr(&policy, "bindings") {
        let role = text(&binding, "role").unwrap_or_default();
        let members = strs(&binding, "members");
        if role == "roles/owner" || role == "roles/editor" {
            results.push(ctx.fail(format!("{role} granted to {} member(s): {}", members.len(), summarise(&members, 5))));
        }
    }
    Ok(results)
}

const BUCKET_PUBLIC: Check = Check {
    id: "CX-GCP-STG-001", title: "Bucket grants a role to allUsers or allAuthenticatedUsers",
    provider: "google-cloud", scope: "bucket",
    refs: &[catalog::GCP_5_1],
    doc: "https://docs.cloud.google.com/storage/docs/access-control/using-iam-permissions", origin: "CIS",
    description: "Bucket grants a role to allUsers or allAuthenticatedUsers.\n\nWhat it tests: the bucket IAM policy for the two public principals.\nWhy it matters: anyone (or any Google account) can read or write the objects the role allows.\nHow to fix: remove the public member and turn on public access prevention.\nCIS GCP 4.0 5.1.",
    reads: &["gcp.bucket_iam"], file: file!(), line: line!(), run: bucket_public,
};
fn bucket_public(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let policy = ctx.get("gcp.bucket_iam")?;
    let mut public: Vec<String> = arr(&policy, "bindings").iter().flat_map(|b| strs(b, "members")).filter(|m| PUBLIC_MEMBERS.contains(&m.as_str())).collect();
    public.sort();
    public.dedup();
    Ok(if public.is_empty() { vec![] } else { vec![ctx.fail(format!("public members granted: {}", public.join(", ")))] })
}

const BUCKET_PAP: Check = Check {
    id: "CX-GCP-STG-002", title: "Bucket does not enforce public access prevention",
    provider: "google-cloud", scope: "bucket",
    refs: &[catalog::NIST_AC_22],
    doc: "https://docs.cloud.google.com/storage/docs/using-public-access-prevention", origin: "own",
    description: "Bucket does not enforce public access prevention.\n\nWhat it tests: iamConfiguration.publicAccessPrevention is 'enforced' on the bucket.\nWhy it matters: without enforcement, a future IAM grant to allUsers makes the bucket public without a review.\nHow to fix: set public access prevention to enforced on the bucket.",
    reads: &["gcp.bucket"], file: file!(), line: line!(), run: bucket_public_access_prevention,
};
fn bucket_public_access_prevention(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let meta = ctx.get("gcp.bucket")?;
    let pap = meta.get("iamConfiguration").and_then(|c| c.get("publicAccessPrevention")).and_then(Value::as_str).unwrap_or("");
    Ok(if pap != "enforced" { vec![ctx.fail(format!("publicAccessPrevention={}", if pap.is_empty() { "unset" } else { pap }))] } else { vec![] })
}

const SA_USER_KEYS: Check = Check {
    id: "CX-GCP-SA-001", title: "Service account has a user-managed key",
    provider: "google-cloud", scope: "service_account",
    refs: &[catalog::GCP_1_5],
    doc: "https://docs.cloud.google.com/iam/docs/key-rotation", origin: "CIS",
    description: "Service account has a user-managed key.\n\nWhat it tests: user-managed keys on the service account (Google-managed keys are not listed).\nWhy it matters: a downloaded key file is a long-lived credential that can leak, and it does not rotate on its own.\nHow to fix: delete the key, and use workload identity or attached service accounts instead.\nCIS GCP 4.0 1.4.",
    reads: &["gcp.sa_keys"], file: file!(), line: line!(), run: sa_user_keys,
};
fn sa_user_keys(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let keys = ctx.get("gcp.sa_keys")?;
    let mut results = Vec::new();
    for key in arr(&keys, "") {
        if key.get("keyType").and_then(Value::as_str) == Some("USER_MANAGED") {
            let name = text(&key, "name").unwrap_or_default();
            let id = name.rsplit('/').next().unwrap_or("");
            results.push(ctx.fail(format!("user-managed key {id} expires {}", text(&key, "validBeforeTime").unwrap_or_else(|| "unknown".into()))));
        }
    }
    Ok(results)
}

fn active_admins(users: &Value) -> Vec<Value> {
    arr(users, "").into_iter().filter(|u| flag(u, "isAdmin") && !flag(u, "suspended") && !flag(u, "archived")).collect()
}

fn email(u: &Value) -> String {
    text(u, "primaryEmail").unwrap_or_default()
}

const SUPER_ADMIN_COUNT: Check = Check {
    id: "GWS-ADM-001", title: "Super admin count is outside the range 2 to 4",
    provider: "google-workspace", scope: "tenant",
    refs: &[catalog::GWS_1_1_1], doc: "https://knowledge.workspace.google.com/admin/users/prebuilt-administrator-roles", origin: "CIS",
    description: "Super admin count is outside the range 2 to 4.\n\nWhat it tests: the number of active super admins in the Workspace customer.\nWhy it matters: one admin is a single point of failure. More than four widens the blast radius of a compromise.\nHow to fix: designate between two and four super admins, and use lower-privilege admin roles for everyone else.\nCIS Google Workspace 1.4 control 1.1.1.\nOnly runs when a Workspace client has been added.",
    reads: &["workspace.users"], file: file!(), line: line!(), run: super_admin_count,
};
fn super_admin_count(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    if !ctx.enabled("workspace") {
        return Ok(vec![]);
    }
    let users = ctx.get("workspace.users")?;
    let admins = active_admins(&users);
    let count = admins.len();
    if (MIN_SUPER_ADMINS..=MAX_SUPER_ADMINS).contains(&count) {
        return Ok(vec![]);
    }
    let mut emails: Vec<String> = admins.iter().map(email).collect();
    emails.sort();
    Ok(vec![ctx.fail_on(
        format!("{count} active super admins, expected {MIN_SUPER_ADMINS} to {MAX_SUPER_ADMINS}: {}", summarise(&emails, 10)),
        "Workspace super admins",
    )])
}

const ADMIN_2SV: Check = Check {
    id: "GWS-ADM-002", title: "Super admin is not enrolled in 2-step verification",
    provider: "google-workspace", scope: "tenant",
    refs: &[catalog::GWS_4_1_1_1, catalog::GWS_4_1_1_3], doc: "https://knowledge.workspace.google.com/admin/security/deploy-2-step-verification", origin: "CIS",
    description: "Super admin is not enrolled in 2-step verification.\n\nWhat it tests: each active super admin's isEnrolledIn2Sv flag.\nWhy it matters: an admin account without a second factor is the highest-value target in the tenant.\nHow to fix: enforce 2-step verification for administrators, preferably with hardware security keys.\nCIS Google Workspace 1.4 controls 4.1.1.1 and 4.1.1.3.\nOnly runs when a Workspace client has been added.",
    reads: &["workspace.users"], file: file!(), line: line!(), run: admin_2sv,
};
fn admin_2sv(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    if !ctx.enabled("workspace") {
        return Ok(vec![]);
    }
    let users = ctx.get("workspace.users")?;
    Ok(active_admins(&users).iter().filter(|u| !flag(u, "isEnrolledIn2Sv"))
        .map(|u| ctx.fail_on("super admin is not enrolled in 2-step verification", email(u))).collect())
}

const USER_2SV: Check = Check {
    id: "GWS-USR-001", title: "Active non-admin users not enrolled in 2-step verification",
    provider: "google-workspace", scope: "tenant",
    refs: &[catalog::GWS_4_1_1_1, catalog::GWS_4_1_1_3], doc: "https://knowledge.workspace.google.com/admin/security/deploy-2-step-verification", origin: "CIS",
    description: "Active users are not enrolled in 2-step verification.\n\nWhat it tests: every active, non-admin user's isEnrolledIn2Sv flag, listed in one result.\nWhy it matters: password-only accounts are the usual route into a Workspace tenant.\nHow to fix: enforce 2-step verification for all users, and report on enrolment weekly until it is complete.\nCIS Google Workspace 1.4 control 4.1.1.3.\nOnly runs when a Workspace client has been added.",
    reads: &["workspace.users"], file: file!(), line: line!(), run: user_2sv,
};
fn user_2sv(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    if !ctx.enabled("workspace") {
        return Ok(vec![]);
    }
    let users = ctx.get("workspace.users")?;
    let mut plain: Vec<String> = arr(&users, "").iter()
        .filter(|u| !flag(u, "suspended") && !flag(u, "archived") && !flag(u, "isAdmin") && !flag(u, "isEnrolledIn2Sv"))
        .map(email).collect();
    plain.sort();
    if plain.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![ctx.fail_on(format!("{} active user(s) not enrolled in 2-step verification: {}", plain.len(), summarise(&plain, 5)), "Workspace users")])
}
