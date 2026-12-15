//! Microsoft Entra ID, through Microsoft Graph only: the requests this package can send, and the checks.
//!
//! Graph is read with GET only. Every path listed in DATASETS is the complete set the tool may request.
//! Azure resource checks (NSG rules, storage, Key Vault) are ARM, not Graph, and are not here.
//!
//! Sign-in: your browser opens Microsoft's sign-in page (read-only Graph scopes) and the code returns to a
//! listener on 127.0.0.1 on this machine. By default it signs in with the sign-in app supplied when AssessIT is built
//! (no app registration needed); a person can register their own app instead (Settings). No Azure CLI, no PowerShell.

use chrono::{DateTime, FixedOffset, Months, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::auth::{oauth_browser_login, Login};
use super::catalog;
use super::engine::*;
use super::{arr, summarise, text};

const AZURE_AD_GRAPH_SP: &str = "369aeace-0da3-434f-a94b-cdd518008814";
const MICROSOFT_TENANTS: [&str; 2] = ["72f988bf-86f1-41af-91ab-2d7cd011db47", "a942cf59-f3c6-4338-acac-d26c18783a46"];

/// The app registration the person created in their own tenant: its application (client) ID and the directory
/// (tenant) ID. Neither is a secret.
#[derive(Clone)]
pub struct MicrosoftApp {
    pub client_id: String,
    pub tenant: String,
}

fn is_guid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5 && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Checks the two IDs the person copied from the app's Overview page.
pub fn parse_app(client_id: &str, tenant: &str) -> Result<MicrosoftApp, String> {
    let (client_id, tenant) = (client_id.trim().to_lowercase(), tenant.trim().to_lowercase());
    if !is_guid(&client_id) {
        return Err("The application (client) ID should look like 12345678-abcd-1234-abcd-1234567890ab. Copy it from the app's Overview page.".into());
    }
    if !is_guid(&tenant) {
        return Err("The directory (tenant) ID should look like 12345678-abcd-1234-abcd-1234567890ab. Copy it from the app's Overview page.".into());
    }
    Ok(MicrosoftApp { client_id, tenant })
}

pub(super) fn login_base(tenant: &str) -> String {
    format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/")
}

/// Client IDs supplied when the app is built, from the environment variables ASSESSIT_MS_GRAPH_CLIENT_ID and
/// ASSESSIT_MS_AZURE_CLIENT_ID (see CONTRIBUTING.md). Nothing is in the source. Without them the person registers
/// their own app (Settings), as a build without these variables requires.
pub(super) const GRAPH_CLIENT: Option<&str> = option_env!("ASSESSIT_MS_GRAPH_CLIENT_ID");
pub(super) const AZURE_CLIENT: Option<&str> = option_env!("ASSESSIT_MS_AZURE_CLIENT_ID");

/// Whether this build carries a built-in Microsoft client ID.
pub fn has_builtin_client() -> bool {
    GRAPH_CLIENT.is_some_and(|c| !c.is_empty())
}

/// The client ID and sign-in address to use: the person's own app if they added one, else the build's client.
pub(super) fn sign_in_app(app: &Option<MicrosoftApp>) -> Result<(String, String), SourceError> {
    match (app, GRAPH_CLIENT.filter(|c| !c.is_empty())) {
        (Some(a), _) => Ok((a.client_id.clone(), login_base(&a.tenant))),
        (None, Some(c)) => Ok((c.to_string(), login_base("organizations"))),
        (None, None) => Err(SourceError("No Microsoft sign-in app is available. Add your own in Settings → Microsoft sign-in app, then scan again.".into())),
    }
}

pub const SCOPES: &str = "Policy.Read.All RoleManagement.Read.Directory User.Read offline_access";
/// The same sign-in also asks for Azure's management API (read-only), so one consent screen covers the Entra and
/// Azure scans and the Azure token can be traded from this sign-in's refresh token. Graph comes first: the access
/// token that comes back is the Graph one.
const SCOPES_WITH_AZURE: &str = "Policy.Read.All RoleManagement.Read.Directory User.Read https://management.azure.com/user_impersonation offline_access";

/// Roles that can read everything this scan reads. Anything less and some reads would come back empty or refused,
/// and "nothing found" would look like a clean result.
const FULL_READ_ROLES: [&str; 2] = ["Global Administrator", "Global Reader"];

pub const DATASETS: &[Dataset] = &[
    Dataset { name: "graph.conditionalAccessPolicies", url: "https://graph.microsoft.com/v1.0/identity/conditionalAccess/policies", items_key: Some("value"), paging: Paging::NextLink,
        doc: "Graph conditionalAccess policies (who they apply to and what they require)", ..Dataset::BASE },
    Dataset { name: "graph.authorizationPolicy", url: "https://graph.microsoft.com/v1.0/policies/authorizationPolicy",
        doc: "Graph authorizationPolicy (user consent and guest access settings)", ..Dataset::BASE },
    Dataset { name: "graph.roleDefinitions", url: "https://graph.microsoft.com/v1.0/roleManagement/directory/roleDefinitions", items_key: Some("value"), paging: Paging::NextLink,
        params: &[("$select", "id,displayName,templateId")], doc: "Graph directory role definitions (names only)", ..Dataset::BASE },
    Dataset { name: "graph.roleAssignments", url: "https://graph.microsoft.com/v1.0/roleManagement/directory/roleAssignments", items_key: Some("value"), paging: Paging::NextLink,
        params: &[("$expand", "principal")], doc: "Graph active directory role assignments, with who holds each", ..Dataset::BASE },

    Dataset { name: "graph.myRoles", url: "https://graph.microsoft.com/v1.0/me/transitiveMemberOf/microsoft.graph.directoryRole", items_key: Some("value"), paging: Paging::NextLink,
        params: &[("$select", "displayName")], doc: "Graph: the directory roles the signed-in account holds right now (checked before the scan starts)", ..Dataset::BASE },
    Dataset { name: "graph.emailOTPMethodPolicy", url: "https://graph.microsoft.com/v1.0/policies/authenticationMethodsPolicy/authenticationMethodConfigurations/email",
        doc: "Graph authenticationMethodConfigurations, email method", ..Dataset::BASE },
    Dataset { name: "graph.applications", url: "https://graph.microsoft.com/v1.0/applications", items_key: Some("value"), paging: Paging::NextLink,
        params: &[("$select", "id,displayName,passwordCredentials,keyCredentials")], doc: "Graph applications, credential fields only", ..Dataset::BASE },
    Dataset { name: "graph.servicePrincipals", url: "https://graph.microsoft.com/v1.0/servicePrincipals", items_key: Some("value"), paging: Paging::NextLink,
        params: &[("$select", "id,appId,displayName,appOwnerOrganizationId,appRoles,passwordCredentials,keyCredentials")],
        doc: "Graph servicePrincipals, credential and consent fields", ..Dataset::BASE },
    Dataset { name: "graph.oauth2PermissionGrants", url: "https://graph.microsoft.com/v1.0/oauth2PermissionGrants", items_key: Some("value"), paging: Paging::NextLink,
        doc: "Graph oauth2PermissionGrants (delegated consent)", ..Dataset::BASE },
];

pub static PACKAGE: Package = Package {
    package: "checks.entra",
    providers: &["entra"],
    datasets: DATASETS,
    scopes: &[ScopeKind::ROOT],
    checks: CHECKS,
    prepare: Some(require_full_read),
};

/// Before reading anything: does the signed-in account hold a role that can see everything? Stops the scan if not.
fn require_full_read(source: &mut Source) -> Result<(), SourceError> {
    let ds = source.dataset("graph.myRoles");
    let roles = source.fetch(ds, &[]).map_err(|e| {
        SourceError(format!("Couldn't check which roles the signed-in account holds, so the scan stopped before reading anything (a partial read could look like a clean result). {}", e.0))
    })?;
    let held: Vec<String> = arr(&roles, "").iter().filter_map(|r| text(r, "displayName")).collect();
    if held.iter().any(|r| FULL_READ_ROLES.contains(&r.as_str())) {
        return Ok(());
    }
    let now = if held.is_empty() { "no active directory roles".to_string() } else { held.join(", ") };
    Err(SourceError(format!(
        "The signed-in account has {now}. This scan needs an active Global Reader or Global Administrator role to see everything, and it stopped before reading anything so a partial read can't look like a clean result. If the role is eligible through Privileged Identity Management, activate it (it may have expired), sign in again and rerun."
    )))
}

/// Signs in through the browser and returns the connection a live scan uses.
/// `refresh` receives the refresh token from this sign-in, so the Azure scan that follows can get its own token
/// without asking the person to sign in again.
pub fn connect(open: Arc<dyn Fn(&str) + Send + Sync>, refresh: Arc<Mutex<Option<String>>>, app: Option<MicrosoftApp>) -> Connect {
    Box::new(move |log, cancel| {
        let (client_id, base) = sign_in_app(&app)?;
        let authorize = format!("{base}authorize");
        let token_url = format!("{base}token");
        let sign_in = |scope: &str| {
            let login = Login { authorize_url: &authorize, token_url: &token_url, client_id: &client_id, scope, client_secret: None, extra: &[("response_mode", "query")] };
            oauth_browser_login(&login, &log, &*open, &cancel, Duration::from_secs(300))
        };
        // If Microsoft won't consent to the Azure scope for this app in this tenant, fall back to Graph alone;
        // the Azure scan then signs in on its own.
        let tok = match sign_in(SCOPES_WITH_AZURE) {
            Err(e) if e.0.starts_with("sign-in failed") || e.0.starts_with("token exchange failed") => {
                log.record("NOTE", &format!("Sign-in with the Azure scope was refused ({}). Signing in again for Entra only.", e.0.chars().take(200).collect::<String>()));
                log.say("Microsoft wouldn't combine Entra and Azure in one sign-in; signing in for Entra only.".to_string());
                sign_in(SCOPES)?
            }
            other => other?,
        };
        if let (Some(r), Ok(mut slot)) = (tok["refresh_token"].as_str(), refresh.lock()) {
            *slot = Some(r.to_string());
        }
        let access = tok["access_token"].as_str().unwrap_or("").to_string();
        let auth: Auth = Box::new(move |_, _| Ok(vec![("Authorization".into(), format!("Bearer {access}")), ("Accept".into(), "application/json".into())]));
        Ok(Api::new(log, auth, cancel))
    })
}

// ---------------- helpers ----------------

/// Graph returns fractional seconds with 0 to 7 digits and a Z or an offset.
fn parse_iso(value: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value).ok()
}

struct CredRow {
    display_name: String,
    kind: &'static str,
    end: Option<String>,
}

fn credential_rows(apps: &Value, service_principals: &Value) -> Vec<CredRow> {
    let mut rows = Vec::new();
    for owner in arr(apps, "").into_iter().chain(arr(service_principals, "")) {
        for (kind, key) in [("Password", "passwordCredentials"), ("Certificate", "keyCredentials")] {
            for cred in arr(&owner, key) {
                let name = text(&owner, "displayName").filter(|s| !s.is_empty()).or_else(|| text(&owner, "appId")).unwrap_or_else(|| "(unnamed)".into());
                rows.push(CredRow { display_name: name, kind, end: text(&cred, "endDateTime") });
            }
        }
    }
    rows
}

struct GrantRow {
    client_name: String,
    client_owner_tenant: Option<String>,
    resource_id: String,
    permission: String,
    consent_type: String,
}

fn grant_rows(grants: &Value, service_principals: &Value) -> Vec<GrantRow> {
    let by_id: HashMap<String, Value> = arr(service_principals, "").into_iter().filter_map(|sp| text(&sp, "id").map(|id| (id, sp))).collect();
    let mut rows = Vec::new();
    for g in arr(grants, "") {
        let client_id = text(&g, "clientId").unwrap_or_default();
        let client = by_id.get(&client_id);
        for scope in text(&g, "scope").unwrap_or_default().split_whitespace() {
            rows.push(GrantRow {
                client_name: client.and_then(|c| text(c, "displayName")).unwrap_or_else(|| client_id.clone()),
                client_owner_tenant: client.and_then(|c| text(c, "appOwnerOrganizationId")),
                resource_id: text(&g, "resourceId").unwrap_or_default(),
                permission: scope.to_string(),
                consent_type: text(&g, "consentType").unwrap_or_default(),
            });
        }
    }
    rows
}

// ---------------- the checks ----------------

pub const CHECKS: &[Check] = &[
    EMAIL_OTP, PASSWORD_CREDENTIALS, EXPIRED_CREDENTIALS, HIGH_PERMISSION_GRANTS, LEGACY_RESOURCE_GRANTS,
    ADMIN_MFA, ALL_USERS_MFA, BLOCK_LEGACY_AUTH, SIGN_IN_RISK, USER_RISK, GLOBAL_ADMIN_COUNT, USER_CONSENT, GUEST_ACCESS,
];

const EMAIL_OTP: Check = Check {
    id: "CX-ENT-001", title: "Email one-time codes for external identities are not explicitly set",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_2_3_7], doc: "https://learn.microsoft.com/en-us/entra/external-id/one-time-passcode", origin: "own",
    description: "Email one-time codes for external identities are not explicitly set.\n\nWhat it tests: the email authentication method is enabled and allows external identities to use it.\nWhy it matters: guest sign-in behaviour then depends on defaults you have not reviewed.\nHow to fix: set the email method to enabled, and set the external-identity option explicitly.",
    reads: &["graph.emailOTPMethodPolicy"], file: file!(), line: line!(), run: email_otp,
};
fn email_otp(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let policy = ctx.get("graph.emailOTPMethodPolicy")?;
    let show = |k: &str| text(&policy, k).unwrap_or_else(|| "None".into());
    if text(&policy, "state").as_deref() != Some("enabled") || text(&policy, "allowExternalIdToUseEmailOtp").as_deref() != Some("enabled") {
        return Ok(vec![ctx.fail_on(format!("state={}, allowExternalIdToUseEmailOtp={}", show("state"), show("allowExternalIdToUseEmailOtp")), "emailOTPMethodPolicy")]);
    }
    Ok(vec![])
}

const PASSWORD_CREDENTIALS: Check = Check {
    id: "CX-ENT-002", title: "Application uses a password credential",
    provider: "entra", scope: "tenant", refs: &[catalog::NIST_IA_5], doc: "https://learn.microsoft.com/en-us/entra/identity-platform/howto-create-service-principal-portal", origin: "own",
    description: "Application uses a password credential (client secret).\n\nWhat it tests: applications and service principals that hold one or more password credentials.\nWhy it matters: client secrets expire, get copied into config files, and are harder to rotate than certificates.\nHow to fix: replace the secret with a certificate or a federated credential, then remove the secret.",
    reads: &["graph.applications", "graph.servicePrincipals"], file: file!(), line: line!(), run: password_credentials,
};
fn password_credentials(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let rows = credential_rows(&ctx.get("graph.applications")?, &ctx.get("graph.servicePrincipals")?);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind == "Password") {
        *counts.entry(r.display_name.clone()).or_default() += 1;
    }
    Ok(counts.into_iter().map(|(name, n)| ctx.fail_on(format!("{n} password credential(s)"), name)).collect())
}

const EXPIRED_CREDENTIALS: Check = Check {
    id: "CX-ENT-003", title: "Latest app credential ends within one month, or has ended",
    provider: "entra", scope: "tenant", refs: &[catalog::NIST_IA_5], doc: "https://learn.microsoft.com/en-us/entra/identity-platform/how-to-add-credentials", origin: "own",
    description: "Latest app credential ends within one month, or has already ended.\n\nWhat it tests: for each application, the credential that ends latest. A flag means that credential\nends before one month from the run date, so the app will lose its sign-in soon or has already lost it.\nWhy it matters: an expiring secret breaks the integration, and an expired one often gets extended\nwithout review.\nHow to fix: issue a new credential now, move the consumer to it, then remove the old one.",
    reads: &["graph.applications", "graph.servicePrincipals"], file: file!(), line: line!(), run: expired_credentials,
};
fn expired_credentials(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let cutoff = ctx.now.checked_add_months(Months::new(1)).unwrap_or(ctx.now);
    let rows = credential_rows(&ctx.get("graph.applications")?, &ctx.get("graph.servicePrincipals")?);
    let mut latest: BTreeMap<String, (DateTime<FixedOffset>, &str)> = BTreeMap::new();
    for r in &rows {
        let Some(end) = r.end.as_deref().and_then(parse_iso) else { continue };
        if latest.get(&r.display_name).is_none_or(|(prev, _)| end > *prev) {
            latest.insert(r.display_name.clone(), (end, r.kind));
        }
    }
    Ok(latest.into_iter()
        .filter(|(_, (end, _))| end.with_timezone(&Utc) < cutoff)
        .map(|(name, (end, kind))| ctx.fail_on(format!("latest {} credential ends {}", kind.to_lowercase(), end.date_naive()), name))
        .collect())
}

const HIGH_PERMISSION_GRANTS: Check = Check {
    id: "CX-ENT-004", title: "Non-Microsoft app holds a ReadWrite or Mail permission",
    provider: "entra", scope: "tenant", refs: &[catalog::NIST_AC_6], doc: "https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-application-permissions", origin: "own",
    description: "Non-Microsoft app holds a ReadWrite or Mail permission.\n\nWhat it tests: delegated consent grants to apps owned by other tenants, where the scope is a\nReadWrite or Mail permission. Grants to Microsoft's own apps are skipped.\nWhy it matters: those permissions can change or read mailboxes and directory content on behalf of users.\nHow to fix: revoke the grant, or reduce it to a read scope the app actually needs.",
    reads: &["graph.oauth2PermissionGrants", "graph.servicePrincipals"], file: file!(), line: line!(), run: high_permission_grants,
};
fn high_permission_grants(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let rows = grant_rows(&ctx.get("graph.oauth2PermissionGrants")?, &ctx.get("graph.servicePrincipals")?);
    Ok(rows.into_iter()
        .filter(|r| !r.client_owner_tenant.as_deref().is_some_and(|t| MICROSOFT_TENANTS.contains(&t)))
        .filter(|r| r.permission.contains("ReadWrite") || r.permission.contains("Mail"))
        .map(|r| {
            let consent = if r.consent_type == "AllPrincipals" { "admin consent" } else { "user consent" };
            ctx.fail_on(format!("{} ({consent})", r.permission), r.client_name)
        })
        .collect())
}

const LEGACY_RESOURCE_GRANTS: Check = Check {
    id: "CX-ENT-005", title: "Grant to legacy Azure AD Graph",
    provider: "entra", scope: "tenant", refs: &[catalog::NIST_SA_22], doc: "https://learn.microsoft.com/en-us/graph/migrate-azure-ad-graph-overview", origin: "own",
    description: "Grant to legacy Azure AD Graph.\n\nWhat it tests: delegated grants whose resource is the retired Azure AD Graph service principal.\nWhy it matters: Azure AD Graph is retired. Apps still on it are a support and security liability.\nHow to fix: move the app to Microsoft Graph, then remove the grant.",
    reads: &["graph.oauth2PermissionGrants", "graph.servicePrincipals"], file: file!(), line: line!(), run: legacy_resource_grants,
};
fn legacy_resource_grants(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let rows = grant_rows(&ctx.get("graph.oauth2PermissionGrants")?, &ctx.get("graph.servicePrincipals")?);
    Ok(rows.into_iter().filter(|r| r.resource_id == AZURE_AD_GRAPH_SP)
        .map(|r| ctx.fail_on(format!("grant {} to Azure AD Graph", r.permission), r.client_name)).collect())
}

// ---------------- Conditional Access and tenant settings ----------------

const GLOBAL_ADMIN_TEMPLATE: &str = "62e90394-69f5-4237-9190-012177145e10";
/// Guests get the same directory access as members.
const GUEST_SAME_AS_MEMBERS: &str = "a0b1b346-4d3e-4e8b-98f8-753987be4970";

fn at_strs(v: &Value, pointer: &str) -> Vec<String> {
    v.pointer(pointer).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// Policies that are switched on. Report-only policies log what they would do but block nobody, so they don't count.
fn enforced(policies: &Value) -> Vec<Value> {
    arr(policies, "").into_iter().filter(|p| text(p, "state").as_deref() == Some("enabled")).collect()
}

fn requires_mfa(p: &Value) -> bool {
    at_strs(p, "/grantControls/builtInControls").iter().any(|c| c == "mfa") || p.pointer("/grantControls/authenticationStrength").is_some_and(|v| !v.is_null())
}

fn covers_all_apps(p: &Value) -> bool {
    at_strs(p, "/conditions/applications/includeApplications").iter().any(|a| a == "All")
}

fn policy_check(ctx: &mut Ctx, matches: fn(&Value) -> bool, missing: &str) -> Result<Vec<Fail>, SourceError> {
    let all = ctx.get("graph.conditionalAccessPolicies")?;
    let on = enforced(&all);
    if on.iter().any(matches) {
        return Ok(vec![]);
    }
    let report_only = arr(&all, "").iter().filter(|p| text(p, "state").as_deref() == Some("enabledForReportingButNotEnforced") && matches(p)).count();
    let extra = if report_only > 0 { format!(" {report_only} matching polic{} in report-only mode don't enforce anything.", if report_only == 1 { "y is" } else { "ies are" }) } else { String::new() };
    Ok(vec![ctx.fail_on(format!("{missing} ({} enforced Conditional Access polic{} in total).{extra}", on.len(), if on.len() == 1 { "y" } else { "ies" }), "Conditional Access")])
}

const ADMIN_MFA: Check = Check {
    id: "CX-ENT-006", title: "No enforced Conditional Access policy requires MFA for administrators",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_2_2_1], doc: "https://learn.microsoft.com/en-us/entra/identity/conditional-access/policy-admin-mfa", origin: "own",
    description: "No enforced Conditional Access policy requires MFA for administrators.\n\nWhat it tests: an enabled policy that covers all cloud apps, targets directory roles (or all users), and requires MFA or an authentication strength. Policies in report-only mode don't count.\nWhy it matters: administrator accounts are the ones attackers want most, and a password alone is the weakest protection.\nHow to fix: create a Conditional Access policy for the administrative roles that requires multifactor authentication, test it in report-only mode, then turn it on.",
    reads: &["graph.conditionalAccessPolicies"], file: file!(), line: line!(), run: admin_mfa,
};
fn admin_mfa(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    policy_check(ctx, |p| {
        requires_mfa(p) && covers_all_apps(p)
            && (!at_strs(p, "/conditions/users/includeRoles").is_empty() || at_strs(p, "/conditions/users/includeUsers").iter().any(|u| u == "All"))
    }, "none requires MFA for administrator roles")
}

const ALL_USERS_MFA: Check = Check {
    id: "CX-ENT-007", title: "No enforced Conditional Access policy requires MFA for all users",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_2_2_2], doc: "https://learn.microsoft.com/en-us/entra/identity/conditional-access/policy-all-users-mfa", origin: "own",
    description: "No enforced Conditional Access policy requires MFA for all users.\n\nWhat it tests: an enabled policy that includes all users, covers all cloud apps, and requires MFA or an authentication strength.\nWhy it matters: a stolen password is enough to sign in for any user the policy doesn't cover.\nHow to fix: create a Conditional Access policy for all users that requires multifactor authentication. Exclude only emergency-access accounts, and keep those monitored.",
    reads: &["graph.conditionalAccessPolicies"], file: file!(), line: line!(), run: all_users_mfa,
};
fn all_users_mfa(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    policy_check(ctx, |p| requires_mfa(p) && covers_all_apps(p) && at_strs(p, "/conditions/users/includeUsers").iter().any(|u| u == "All"),
        "none requires MFA for all users")
}

const BLOCK_LEGACY_AUTH: Check = Check {
    id: "CX-ENT-008", title: "No enforced Conditional Access policy blocks legacy authentication",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_2_2_3], doc: "https://learn.microsoft.com/en-us/entra/identity/conditional-access/policy-block-legacy-authentication", origin: "own",
    description: "No enforced Conditional Access policy blocks legacy authentication.\n\nWhat it tests: an enabled policy that includes all users, targets Exchange ActiveSync and other legacy clients, and blocks access.\nWhy it matters: legacy protocols can't do MFA, so they let attackers sign in with a password alone.\nHow to fix: create a Conditional Access policy that blocks access for the legacy client app types for all users.",
    reads: &["graph.conditionalAccessPolicies"], file: file!(), line: line!(), run: block_legacy_auth,
};
fn block_legacy_auth(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    policy_check(ctx, |p| {
        let clients = at_strs(p, "/conditions/clientAppTypes");
        at_strs(p, "/grantControls/builtInControls").iter().any(|c| c == "block")
            && clients.iter().any(|c| c == "exchangeActiveSync") && clients.iter().any(|c| c == "other")
            && at_strs(p, "/conditions/users/includeUsers").iter().any(|u| u == "All")
    }, "none blocks legacy authentication")
}

const SIGN_IN_RISK: Check = Check {
    id: "CX-ENT-009", title: "No enforced sign-in risk policy",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_2_2_7], doc: "https://learn.microsoft.com/en-us/entra/id-protection/howto-identity-protection-configure-risk-policies", origin: "own",
    description: "No enforced sign-in risk policy.\n\nWhat it tests: an enabled Conditional Access policy that reacts to sign-in risk levels. This feature needs Microsoft Entra ID P2.\nWhy it matters: without it, a sign-in that Microsoft rates risky (impossible travel, anonymising network) gets through the same as any other.\nHow to fix: add a sign-in risk condition to a Conditional Access policy that requires MFA at medium risk and above.",
    reads: &["graph.conditionalAccessPolicies"], file: file!(), line: line!(), run: sign_in_risk,
};
fn sign_in_risk(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    policy_check(ctx, |p| !at_strs(p, "/conditions/signInRiskLevels").is_empty(), "none reacts to sign-in risk (needs Entra ID P2)")
}

const USER_RISK: Check = Check {
    id: "CX-ENT-010", title: "No enforced user risk policy",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_2_2_6], doc: "https://learn.microsoft.com/en-us/entra/id-protection/howto-identity-protection-configure-risk-policies", origin: "own",
    description: "No enforced user risk policy.\n\nWhat it tests: an enabled Conditional Access policy that reacts to user risk levels. This feature needs Microsoft Entra ID P2.\nWhy it matters: accounts Microsoft believes are compromised (leaked credentials) keep working normally.\nHow to fix: add a user risk condition to a Conditional Access policy that requires a secure password change at high risk.",
    reads: &["graph.conditionalAccessPolicies"], file: file!(), line: line!(), run: user_risk,
};
fn user_risk(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    policy_check(ctx, |p| !at_strs(p, "/conditions/userRiskLevels").is_empty(), "none reacts to user risk (needs Entra ID P2)")
}

const GLOBAL_ADMIN_COUNT: Check = Check {
    id: "CX-ENT-011", title: "Global Administrator count is outside two to four",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_1_1_3], doc: "https://learn.microsoft.com/en-us/entra/identity/role-based-access-control/best-practices", origin: "own",
    description: "Global Administrator count is outside two to four.\n\nWhat it tests: how many distinct accounts hold an active Global Administrator assignment (users, groups count as one each; role-assignable groups are not expanded).\nWhy it matters: one leaves no backup if the account is locked out; many widens the number of accounts that can take over the tenant.\nHow to fix: keep between two and four, and make the rest eligible through Privileged Identity Management.",
    reads: &["graph.roleDefinitions", "graph.roleAssignments"], file: file!(), line: line!(), run: global_admin_count,
};
fn global_admin_count(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let defs = ctx.get("graph.roleDefinitions")?;
    let ga_id = arr(&defs, "").iter().find(|d| text(d, "templateId").as_deref() == Some(GLOBAL_ADMIN_TEMPLATE)).and_then(|d| text(d, "id")).unwrap_or_else(|| GLOBAL_ADMIN_TEMPLATE.into());
    let assigned = ctx.get("graph.roleAssignments")?;
    let mut who: BTreeMap<String, String> = BTreeMap::new();
    for a in arr(&assigned, "").iter().filter(|a| text(a, "roleDefinitionId").as_deref() == Some(ga_id.as_str())) {
        let id = text(a, "principalId").unwrap_or_default();
        let name = a.pointer("/principal/userPrincipalName").or_else(|| a.pointer("/principal/displayName")).and_then(Value::as_str).unwrap_or(&id).to_string();
        who.insert(id, name);
    }
    let n = who.len();
    if (2..=4).contains(&n) {
        return Ok(vec![]);
    }
    let list = summarise(&who.values().cloned().collect::<Vec<_>>(), 6);
    Ok(vec![ctx.fail_on(format!("{n} active Global Administrator{}: {list}", if n == 1 { "" } else { "s" }), "Global Administrator role")])
}

const USER_CONSENT: Check = Check {
    id: "CX-ENT-012", title: "Users can consent to apps accessing company data",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_1_5_1], doc: "https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/configure-user-consent", origin: "own",
    description: "Users can consent to apps accessing company data.\n\nWhat it tests: the tenant's default user role permissions grant users the right to consent to apps on their own.\nWhy it matters: one user clicking Accept can give an attacker's app access to mail and files.\nHow to fix: turn user consent off, or limit it to verified publishers and low-risk permissions, and set up the admin consent workflow.",
    reads: &["graph.authorizationPolicy"], file: file!(), line: line!(), run: user_consent,
};
fn user_consent(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let policy = ctx.get("graph.authorizationPolicy")?;
    let grants: Vec<String> = at_strs(&policy, "/defaultUserRolePermissions/permissionGrantPoliciesAssigned").into_iter().filter(|g| g.starts_with("ManagePermissionGrantsForSelf")).collect();
    if grants.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![ctx.fail_on(format!("users may consent under: {}", grants.join(", ")), "authorizationPolicy")])
}

const GUEST_ACCESS: Check = Check {
    id: "CX-ENT-013", title: "Guest users have the same directory access as members",
    provider: "entra", scope: "tenant", refs: &[catalog::M365_5_1_6_2], doc: "https://learn.microsoft.com/en-us/entra/identity/users/users-restrict-guest-permissions", origin: "own",
    description: "Guest users have the same directory access as members.\n\nWhat it tests: the guest user access restriction setting is the most permissive one.\nWhy it matters: an outside guest can then list users and groups just like an employee.\nHow to fix: set guest access to limited, or to restricted (own objects only).",
    reads: &["graph.authorizationPolicy"], file: file!(), line: line!(), run: guest_access,
};
fn guest_access(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let policy = ctx.get("graph.authorizationPolicy")?;
    if text(&policy, "guestUserRoleId").as_deref() == Some(GUEST_SAME_AS_MEMBERS) {
        return Ok(vec![ctx.fail_on("guestUserRoleId is the same-as-members role", "authorizationPolicy")]);
    }
    Ok(vec![])
}
