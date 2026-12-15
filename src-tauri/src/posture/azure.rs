//! Azure subscriptions, through Azure Resource Manager (ARM) only: the requests this package can send, and the checks.
//!
//! Every request is a GET (list) under a subscription the signed-in account can read. The request guard allows only
//! the paths declared in DATASETS. Defender for Cloud results are read too when the subscription has them, and are
//! skipped (with a line in the log) when it doesn't. Nothing is changed in Azure.
//!
//! Sign-in: your browser opens Microsoft's sign-in page and the code returns to a listener on 127.0.0.1 on this
//! machine. The token is for ARM (Azure's management API). It is first requested from the Entra sign-in's refresh token
//! so you sign in once; the browser opens a second time only if Microsoft refuses that.
//! The account needs the Reader role on the subscriptions to scan; Security Reader adds the Defender results.

use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::auth::{oauth_browser_login, refresh_access, Login};
use super::microsoft;
use super::catalog;
use super::engine::*;
use super::{arr, summarise, text};

const SCOPES: &str = "https://management.azure.com/user_impersonation offline_access";

const OWNER: &str = "8e3af657-a8ff-443c-a75c-2fe8c4bcb635";
const CONTRIBUTOR: &str = "b24988ac-6180-42a0-ab88-20f7382dd24c";
const USER_ACCESS_ADMIN: &str = "18d7d88d-d35e-4fb5-a5c3-7773c20a72d9";

pub const DATASETS: &[Dataset] = &[
    Dataset { name: "azure.subscriptions", url: "https://management.azure.com/subscriptions", items_key: Some("value"), paging: Paging::NextLink,
        params: &[("api-version", "2022-12-01")], doc: "ARM: the subscriptions the signed-in account can see", ..Dataset::BASE },
    Dataset { name: "azure.role_assignments", scope: "subscription", url: "https://management.azure.com/subscriptions/{subscription}/providers/Microsoft.Authorization/roleAssignments",
        items_key: Some("value"), paging: Paging::NextLink, params: &[("api-version", "2022-04-01")], doc: "ARM role assignments in one subscription", ..Dataset::BASE },
    Dataset { name: "azure.storage_accounts", scope: "subscription", url: "https://management.azure.com/subscriptions/{subscription}/providers/Microsoft.Storage/storageAccounts",
        items_key: Some("value"), paging: Paging::NextLink, params: &[("api-version", "2023-01-01")], doc: "ARM storage accounts in one subscription", ..Dataset::BASE },
    Dataset { name: "azure.key_vaults", scope: "subscription", url: "https://management.azure.com/subscriptions/{subscription}/providers/Microsoft.KeyVault/vaults",
        items_key: Some("value"), paging: Paging::NextLink, params: &[("api-version", "2023-07-01")], doc: "ARM key vaults in one subscription", ..Dataset::BASE },
    Dataset { name: "azure.defender_assessments", scope: "subscription", url: "https://management.azure.com/subscriptions/{subscription}/providers/Microsoft.Security/assessments",
        items_key: Some("value"), paging: Paging::NextLink, params: &[("api-version", "2021-06-01"), ("$expand", "metadata")], optional: true,
        doc: "Defender for Cloud assessments in one subscription (skipped if Defender isn't available to the account)", ..Dataset::BASE },
];

pub static PACKAGE: Package = Package {
    package: "checks.azure",
    providers: &["azure"],
    datasets: DATASETS,
    scopes: &[
        ScopeKind::ROOT,
        ScopeKind { name: "subscription", parent: Some("tenant"), dataset: Some("azure.subscriptions"), key: Some("subscription"),
            pick: |r| match text(r, "state").as_deref() { Some("Disabled") | Some("Deleted") => None, _ => text(r, "subscriptionId") } },
    ],
    checks: CHECKS,
    prepare: Some(require_subscriptions),
};

/// If no subscription is visible, nothing below can be read, and "nothing found" must not look like a clean result.
fn require_subscriptions(source: &mut Source) -> Result<(), SourceError> {
    let ds = source.dataset("azure.subscriptions");
    let subs = source.fetch(ds, &[]).map_err(|e| SourceError(format!("Couldn't list Azure subscriptions, so the Azure part of the scan stopped. {}", e.0)))?;
    let usable = arr(&subs, "").iter().filter(|s| !matches!(text(s, "state").as_deref(), Some("Disabled") | Some("Deleted"))).count();
    if usable == 0 {
        return Err(SourceError("No Azure subscriptions are visible to the signed-in account. If you have none, there is nothing to scan here. If you do, ask for the Reader role on them (Security Reader adds Defender results), then sign in and rerun.".into()));
    }
    source.log.say(format!("Azure: {usable} subscription(s) visible."));
    Ok(())
}

/// Gets Azure's management token without a second sign-in if it can: the refresh token from the Entra sign-in is
/// traded for it, first as the same app, then as a second app. If Microsoft refuses both, the browser opens once more.
pub fn connect(open: Arc<dyn Fn(&str) + Send + Sync>, refresh: Arc<Mutex<Option<String>>>, app: Option<microsoft::MicrosoftApp>) -> Connect {
    Box::new(move |log, cancel| {
        let (entra_client, base) = microsoft::sign_in_app(&app)?;
        // Their own app is used alone; otherwise the Entra client first, then the second one.
        let azure_client = microsoft::AZURE_CLIENT.filter(|c| !c.is_empty()).filter(|_| app.is_none());
        let mut clients: Vec<String> = vec![entra_client.clone()];
        clients.extend(azure_client.map(String::from));
        let browser_client = azure_client.map(String::from).unwrap_or(entra_client);
        let token_url = format!("{base}token");
        let bearer = |access: String| -> Auth { Box::new(move |_, _| Ok(vec![("Authorization".into(), format!("Bearer {access}")), ("Accept".into(), "application/json".into())])) };
        let held = refresh.lock().ok().and_then(|r| r.clone());
        if let Some(rt) = held {
            for client in &clients {
                match refresh_access(&token_url, client, &rt, SCOPES) {
                    Ok(access) => {
                        log.record("OK", "Azure token from the Entra sign-in (no second sign-in needed)");
                        log.say("Azure: using your Entra sign-in, no second sign-in needed.".to_string());
                        return Ok(Api::new(log, bearer(access), cancel));
                    }
                    Err(e) => log.record("NOTE", &format!("Azure token not available from the Entra sign-in with app {client}: {}", e.0)),
                }
            }
            log.say("Azure: Microsoft wouldn't reuse the Entra sign-in for Azure, so the browser opens once more.".to_string());
        }
        let authorize = format!("{base}authorize");
        let login = Login { authorize_url: &authorize, token_url: &token_url, client_id: &browser_client, scope: SCOPES, client_secret: None, extra: &[("response_mode", "query")] };
        let tok = oauth_browser_login(&login, &log, &*open, &cancel, Duration::from_secs(300))?;
        let access = tok["access_token"].as_str().unwrap_or("").to_string();
        Ok(Api::new(log, bearer(access), cancel))
    })
}

// ---------------- helpers ----------------

struct Assignment {
    principal_id: String,
    principal_type: String,
    role: String,
    scope: String,
}

fn assignments(v: &Value) -> Vec<Assignment> {
    arr(v, "").iter().map(|a| {
        let p = a.get("properties").unwrap_or(&Value::Null);
        Assignment {
            principal_id: text(p, "principalId").unwrap_or_default(),
            principal_type: text(p, "principalType").unwrap_or_default(),
            role: text(p, "roleDefinitionId").unwrap_or_default().rsplit('/').next().unwrap_or("").to_lowercase(),
            scope: text(p, "scope").unwrap_or_default(),
        }
    }).collect()
}

fn role_name(guid: &str) -> &'static str {
    match guid {
        OWNER => "Owner",
        CONTRIBUTOR => "Contributor",
        USER_ACCESS_ADMIN => "User Access Administrator",
        _ => "role",
    }
}

fn prop<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    v.get("properties").and_then(|p| p.pointer(path))
}

/// The subscription's name as Azure shows it, or its id if the list doesn't have it.
fn sub_label(ctx: &mut Ctx, id: &str) -> Result<String, SourceError> {
    let subs = ctx.get("azure.subscriptions")?;
    Ok(arr(&subs, "").iter().find(|s| text(s, "subscriptionId").as_deref() == Some(id)).and_then(|s| text(s, "displayName")).filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string()))
}

/// A resource path like /subscriptions/x/resourceGroups/rg/providers/Microsoft.KeyVault/vaults/kv1 as a person would
/// say it: "kv1 (Key vault, resource group rg)". A subscription path becomes the subscription's name.
fn friendly_resource(ctx: &mut Ctx, id: &str) -> Result<String, SourceError> {
    let parts: Vec<&str> = id.trim_matches('/').split('/').collect();
    let lower: Vec<String> = parts.iter().map(|p| p.to_lowercase()).collect();
    if lower.len() == 2 && lower[0] == "subscriptions" {
        return sub_label(ctx, parts[1]);
    }
    let group = lower.iter().position(|p| p == "resourcegroups").and_then(|i| parts.get(i + 1)).map(|g| format!(", resource group {g}")).unwrap_or_default();
    let kind = lower.iter().position(|p| p == "providers").and_then(|i| lower.get(i + 2)).map(|k| match k.as_str() {
        "vaults" => "Key vault", "storageaccounts" => "Storage account", "virtualmachines" => "Virtual machine", "servers" => "SQL server",
        "managedinstances" => "SQL managed instance", "networksecuritygroups" => "Network security group", "sites" => "App Service",
        "managedclusters" => "Kubernetes cluster", "registries" => "Container registry", other => other,
    }.to_string());
    match (parts.last(), kind) {
        (Some(name), Some(k)) if parts.len() > 4 => Ok(format!("{name} ({k}{group})")),
        _ => Ok(id.to_string()),
    }
}

fn name_of(v: &Value) -> String {
    text(v, "name").or_else(|| text(v, "id")).unwrap_or_else(|| "(unnamed)".into())
}

// ---------------- the checks ----------------

pub const CHECKS: &[Check] = &[
    TOO_MANY_OWNERS, SERVICE_PRINCIPAL_ADMIN, STORAGE_PUBLIC_BLOBS, STORAGE_HTTP, STORAGE_OPEN_FIREWALL,
    VAULT_NO_RBAC, VAULT_NO_PURGE_PROTECTION, VAULT_OPEN_FIREWALL, VAULT_NO_PRIVATE_LINK,
    DEF_AC2, DEF_AC3, DEF_AC6, DEF_AC22, DEF_AU12, DEF_CP9, DEF_IA2, DEF_SC7, DEF_SI4,
    DEF_SI2, DEF_SC8, DEF_SC28, DEF_SI3, DEF_IA5, DEF_CM6, DEFENDER_OTHER,
];

const TOO_MANY_OWNERS: Check = Check {
    id: "CX-AZ-IAM-001", title: "Subscription has more than three Owners",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_AC_6], doc: "https://learn.microsoft.com/en-us/azure/role-based-access-control/best-practices", origin: "own",
    description: "Subscription has more than three Owners.\n\nWhat it tests: role assignments of Owner made directly on the subscription (users, groups and service principals each count once).\nWhy it matters: Owner can change anything, including who else has access. Each extra owner is another account that can take over the subscription.\nHow to fix: keep Owner to a few accounts, move day-to-day work to narrower roles, and make the rest eligible through Privileged Identity Management.",
    reads: &["azure.role_assignments", "azure.subscriptions"], file: file!(), line: line!(), run: too_many_owners,
};
fn too_many_owners(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let own_scope = format!("/subscriptions/{}", ctx.resource).to_lowercase();
    let owners: Vec<String> = assignments(&ctx.get("azure.role_assignments")?).into_iter()
        .filter(|a| a.role == OWNER && a.scope.to_lowercase() == own_scope).map(|a| a.principal_id).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if owners.len() <= 3 {
        return Ok(vec![]);
    }
    let sub = ctx.resource.clone();
    let name = sub_label(ctx, &sub)?;
    Ok(vec![ctx.fail_on(format!("{} Owner assignments on the subscription: {}", owners.len(), summarise(&owners, 6)), name)])
}

const SERVICE_PRINCIPAL_ADMIN: Check = Check {
    id: "CX-AZ-IAM-002", title: "Service principal holds an administrative role",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_AC_6], doc: "https://learn.microsoft.com/en-us/azure/role-based-access-control/best-practices", origin: "own",
    description: "Service principal holds an administrative role.\n\nWhat it tests: Owner, Contributor or User Access Administrator assigned to a service principal at the subscription or resource-group level.\nWhy it matters: a leaked secret for that application can then change or delete resources, or grant itself more access.\nHow to fix: give the service principal a narrower built-in role on only the resources it needs, and remove the broad assignment.",
    reads: &["azure.role_assignments"], file: file!(), line: line!(), run: service_principal_admin,
};
fn service_principal_admin(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let rows = assignments(&ctx.get("azure.role_assignments")?);
    Ok(rows.into_iter()
        .filter(|a| a.principal_type == "ServicePrincipal" && [OWNER, CONTRIBUTOR, USER_ACCESS_ADMIN].contains(&a.role.as_str()))
        .filter(|a| { let s = a.scope.to_lowercase(); s.starts_with("/subscriptions/") && !s.contains("/providers/") || s.contains("/resourcegroups/") && !s.contains("/providers/") })
        .map(|a| ctx.fail_on(format!("{} at {} (look the id up in Entra: Enterprise applications, Object ID)", role_name(&a.role), a.scope), format!("service principal {}", a.principal_id))).collect())
}

const STORAGE_PUBLIC_BLOBS: Check = Check {
    id: "CX-AZ-STG-001", title: "Storage account allows public blob access",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_AC_22], doc: "https://learn.microsoft.com/en-us/azure/storage/blobs/anonymous-read-access-prevent", origin: "own",
    description: "Storage account allows public blob access.\n\nWhat it tests: the account-level setting allowBlobPublicAccess. Unset counts as allowed, because that is Azure's default for older accounts.\nWhy it matters: with it on, a single container set to public exposes its contents to anyone on the internet.\nHow to fix: turn off \"Allow Blob anonymous access\" on the storage account.",
    reads: &["azure.storage_accounts"], file: file!(), line: line!(), run: storage_public_blobs,
};
fn storage_public_blobs(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let accounts = arr(&ctx.get("azure.storage_accounts")?, "");
    Ok(accounts.iter().filter(|a| prop(a, "/allowBlobPublicAccess").and_then(Value::as_bool).unwrap_or(true))
        .map(|a| { let v = prop(a, "/allowBlobPublicAccess").map(|v| v.to_string()).unwrap_or_else(|| "not set".into()); ctx.fail_on(format!("allowBlobPublicAccess={v}"), name_of(a)) }).collect())
}

const STORAGE_HTTP: Check = Check {
    id: "CX-AZ-STG-002", title: "Storage account accepts unencrypted (HTTP) requests",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_SC_8], doc: "https://learn.microsoft.com/en-us/azure/storage/common/storage-require-secure-transfer", origin: "own",
    description: "Storage account accepts unencrypted (HTTP) requests.\n\nWhat it tests: supportsHttpsTrafficOnly is off.\nWhy it matters: traffic over plain HTTP can be read or changed on the network.\nHow to fix: turn on \"Secure transfer required\".",
    reads: &["azure.storage_accounts"], file: file!(), line: line!(), run: storage_http,
};
fn storage_http(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let accounts = arr(&ctx.get("azure.storage_accounts")?, "");
    Ok(accounts.iter().filter(|a| prop(a, "/supportsHttpsTrafficOnly").and_then(Value::as_bool) == Some(false)).map(|a| ctx.fail_on("supportsHttpsTrafficOnly=false", name_of(a))).collect())
}

const STORAGE_OPEN_FIREWALL: Check = Check {
    id: "CX-AZ-STG-003", title: "Storage account firewall allows all networks",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_SC_7], doc: "https://learn.microsoft.com/en-us/azure/storage/common/storage-network-security", origin: "own",
    description: "Storage account firewall allows all networks.\n\nWhat it tests: the network rule default action is Allow while public network access is enabled.\nWhy it matters: the account answers to every address on the internet, so only keys and permissions stand in the way.\nHow to fix: set the default action to Deny and allow only the networks, private endpoints or addresses that need access.",
    reads: &["azure.storage_accounts"], file: file!(), line: line!(), run: storage_open_firewall,
};
fn storage_open_firewall(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let accounts = arr(&ctx.get("azure.storage_accounts")?, "");
    Ok(accounts.iter()
        .filter(|a| prop(a, "/publicNetworkAccess").and_then(Value::as_str) != Some("Disabled") && prop(a, "/networkAcls/defaultAction").and_then(Value::as_str) != Some("Deny"))
        .map(|a| ctx.fail_on(format!("networkAcls.defaultAction={}, publicNetworkAccess={}", prop(a, "/networkAcls/defaultAction").and_then(Value::as_str).unwrap_or("Allow"), prop(a, "/publicNetworkAccess").and_then(Value::as_str).unwrap_or("Enabled")), name_of(a))).collect())
}

const VAULT_NO_RBAC: Check = Check {
    id: "CX-AZ-KV-001", title: "Key vault uses access policies instead of Azure RBAC",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_AC_6], doc: "https://learn.microsoft.com/en-us/azure/key-vault/general/rbac-migration", origin: "own",
    description: "Key vault uses access policies instead of Azure RBAC.\n\nWhat it tests: enableRbacAuthorization is off.\nWhy it matters: access policies are managed per vault and can't be reviewed with the rest of your role assignments.\nHow to fix: switch the vault's permission model to Azure role-based access control and recreate the needed assignments.",
    reads: &["azure.key_vaults"], file: file!(), line: line!(), run: vault_no_rbac,
};
fn vault_no_rbac(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let vaults = arr(&ctx.get("azure.key_vaults")?, "");
    Ok(vaults.iter().filter(|v| prop(v, "/enableRbacAuthorization").and_then(Value::as_bool) != Some(true)).map(|v| ctx.fail_on("enableRbacAuthorization is off", name_of(v))).collect())
}

const VAULT_NO_PURGE_PROTECTION: Check = Check {
    id: "CX-AZ-KV-002", title: "Key vault has no purge protection",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_CP_9], doc: "https://learn.microsoft.com/en-us/azure/key-vault/general/soft-delete-overview", origin: "own",
    description: "Key vault has no purge protection.\n\nWhat it tests: enablePurgeProtection is off.\nWhy it matters: someone with delete rights can permanently destroy keys and secrets during the soft-delete window.\nHow to fix: turn on purge protection. It can't be turned off again.",
    reads: &["azure.key_vaults"], file: file!(), line: line!(), run: vault_no_purge_protection,
};
fn vault_no_purge_protection(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let vaults = arr(&ctx.get("azure.key_vaults")?, "");
    Ok(vaults.iter().filter(|v| prop(v, "/enablePurgeProtection").and_then(Value::as_bool) != Some(true)).map(|v| ctx.fail_on("enablePurgeProtection is off", name_of(v))).collect())
}

const VAULT_OPEN_FIREWALL: Check = Check {
    id: "CX-AZ-KV-003", title: "Key vault firewall allows all networks",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_SC_7], doc: "https://learn.microsoft.com/en-us/azure/key-vault/general/network-security", origin: "own",
    description: "Key vault firewall allows all networks.\n\nWhat it tests: the vault's network rule default action is Allow.\nWhy it matters: the vault answers to every address on the internet.\nHow to fix: set the default action to Deny and allow only trusted networks or private endpoints.",
    reads: &["azure.key_vaults"], file: file!(), line: line!(), run: vault_open_firewall,
};
fn vault_open_firewall(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let vaults = arr(&ctx.get("azure.key_vaults")?, "");
    Ok(vaults.iter().filter(|v| prop(v, "/networkAcls/defaultAction").and_then(Value::as_str) != Some("Deny")).map(|v| ctx.fail_on(format!("networkAcls.defaultAction={}", prop(v, "/networkAcls/defaultAction").and_then(Value::as_str).unwrap_or("Allow")), name_of(v))).collect())
}

const VAULT_NO_PRIVATE_LINK: Check = Check {
    id: "CX-AZ-KV-004", title: "Key vault has no private endpoint",
    provider: "azure", scope: "subscription", refs: &[catalog::NIST_SC_7], doc: "https://learn.microsoft.com/en-us/azure/key-vault/general/private-link-service", origin: "own",
    description: "Key vault has no private endpoint.\n\nWhat it tests: the vault has no private endpoint connection.\nWhy it matters: without one, applications reach the vault over its public address.\nHow to fix: create a private endpoint for the vault and, once it works, turn off public network access.",
    reads: &["azure.key_vaults"], file: file!(), line: line!(), run: vault_no_private_link,
};
fn vault_no_private_link(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> {
    let vaults = arr(&ctx.get("azure.key_vaults")?, "");
    Ok(vaults.iter().filter(|v| prop(v, "/privateEndpointConnections").and_then(Value::as_array).is_none_or(|a| a.is_empty())).map(|v| ctx.fail_on("no private endpoint connections", name_of(v))).collect())
}

// ---------------- Defender for Cloud ----------------
//
// Microsoft's own recommendations, shown beside ours. The severity inside them is Microsoft's, so it goes in the
// evidence and never decides our level. A recommendation gets a level the same way our checks do: through a published
// control. The table below says which NIST SP 800-53 control each known recommendation relates to (our own reading
// of its name); the level then comes from NIST's baselines. A recommendation not in the table is listed as Not rated.

/// (recommendation name as Defender words it, in lower case, the group it belongs to)
const DEFENDER_MAP: &[(&str, &str)] = &[
    ("guest accounts with read permissions on azure resources should be removed", "AC2"),
    ("guest accounts with write permissions on azure resources should be removed", "AC2"),
    ("guest accounts with owner permissions on azure resources should be removed", "AC2"),
    ("disabled accounts with read and write permissions on azure resources should be removed", "AC2"),
    ("disabled accounts with owner permissions on azure resources should be removed", "AC2"),
    ("blocked accounts with read and write permissions on azure resources should be removed", "AC2"),
    ("blocked accounts with owner permissions on azure resources should be removed", "AC2"),
    ("permissions of inactive identities in your azure subscription should be revoked", "AC2"),
    ("role-based access control should be used on azure keyvault services", "AC3"),
    ("role-based access control should be used on azure keyvault services (akv)", "AC3"),
    ("a maximum of 3 owners should be designated for subscriptions", "AC6"),
    ("there should be more than one owner assigned to subscriptions", "AC6"),
    ("privileged roles should not have permanent access at the subscription and resource group level", "AC6"),
    ("service principals should not be assigned with administrative roles at the subscription and resource group level", "AC6"),
    ("azure overprovisioned identities should have only the necessary permissions", "AC6"),
    ("storage account public access should be disallowed", "AC22"),
    ("key vaults should have deletion protection enabled", "CP9"),
    ("diagnostic logs in key vault should be enabled", "AU12"),
    ("azure sql managed instance should have microsoft entra-only authentication enabled", "IA2"),
    ("microsoft defender for key vault should be enabled", "SI4"),
    ("firewall should be enabled on key vault", "SC7"),
    ("azure key vaults should use private link", "SC7"),
];

/// Wording rules for the many recommendations that follow a pattern ("Update <package>", "... should use private link").
/// Checked in order after the exact names; the first match wins. Each is our reading of what the recommendation is
/// about, expressed as a NIST control; a name no rule matches stays Not rated.
const DEFENDER_RULES: &[(&[&str], &str)] = &[
    (&["update ", "vulnerabilit", "missing system updates"], "SI2"),
    (&["private link", "private endpoint", "public network access", "virtual network rules", "network access", "firewall", "network ports", "internet", "ip forwarding", "network watcher", "allow access to azure services", "public ip", "exposed to the public"], "SC7"),
    (&["microsoft defender", "application insights"], "SI4"),
    (&["diagnostic logs", "resource logs", "auditing", "pgaudit", "logfiles.retention", "track all users"], "AU12"),
    (&["secure transfer", "via ssl", "tls"], "SC8"),
    (&["encryption", "customer-managed keys"], "SC28"),
    (&["backup"], "CP9"),
    (&["anti-virus", "antivirus", "edr "], "SI3"),
    (&["unverified ssh private key", "connection string"], "IA5"),
    (&["entra", "active directory only", "authentication should be enabled", "managed identity"], "IA2"),
    (&["orphan"], "AC2"),
    (&["shared key access"], "AC3"),
    (&["principals", "permissions", "database owners", "memberships", "roles"], "AC6"),
    (&["guest configuration"], "CM6"),
];

pub(super) fn defender_group(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    DEFENDER_MAP.iter().find(|(k, _)| *k == n).map(|(_, g)| *g)
        .or_else(|| DEFENDER_RULES.iter().find(|(words, _)| words.iter().any(|w| n.starts_with(w) || n.contains(w))).map(|(_, g)| *g))
}

/// One finding per unhealthy assessment in `group` (None: the recommendations the table doesn't know).
fn defender_findings(ctx: &mut Ctx, group: Option<&str>) -> Result<Vec<Fail>, SourceError> {
    let rows = arr(&ctx.get("azure.defender_assessments")?, "");
    let mut out = Vec::new();
    let sub = ctx.resource.clone();
    for a in rows.iter().filter(|a| prop(a, "/status/code").and_then(Value::as_str) == Some("Unhealthy")) {
        let title = prop(a, "/displayName").and_then(Value::as_str).unwrap_or("(unnamed recommendation)");
        if defender_group(title) != group {
            continue;
        }
        let severity = prop(a, "/metadata/severity").and_then(Value::as_str).unwrap_or("unknown");
        let id = prop(a, "/resourceDetails/Id").or_else(|| prop(a, "/resourceDetails/id")).and_then(Value::as_str).map(String::from).unwrap_or_else(|| format!("/subscriptions/{sub}"));
        let resource = friendly_resource(ctx, &id)?;
        out.push(ctx.fail_on(format!("{title} (Microsoft severity: {severity})"), resource));
    }
    Ok(out)
}

const DEF_DOC: &str = "https://learn.microsoft.com/en-us/azure/defender-for-cloud/review-security-recommendations";
macro_rules! defender_check {
    ($konst:ident, $run:ident, $id:literal, $title:literal, $group:expr, $refs:expr) => {
        const $konst: Check = Check {
            id: $id, title: $title, provider: "azure", scope: "subscription", refs: $refs, doc: DEF_DOC, origin: "microsoft",
            description: concat!($title, ".\n\nWhat it tests: every Microsoft Defender for Cloud assessment that is Unhealthy and in this group (one finding per affected resource). Skipped when the account can't read Defender results.\nWhy it matters: Microsoft's own analysis goes beyond what a read-only configuration check can see.\nHow to fix: open the recommendation in Defender for Cloud and follow its remediation steps. Microsoft's severity is shown in the evidence; it is not our rating."),
            reads: &["azure.defender_assessments", "azure.subscriptions"], file: file!(), line: line!(), run: $run,
        };
        fn $run(ctx: &mut Ctx) -> Result<Vec<Fail>, SourceError> { defender_findings(ctx, $group) }
    };
}

defender_check!(DEF_AC2, def_ac2, "CX-AZ-DEF-AC2", "An account that should be removed or reviewed still has access", Some("AC2"), &[catalog::NIST_AC_2]);
defender_check!(DEF_AC3, def_ac3, "CX-AZ-DEF-AC3", "Access to a resource isn't enforced through RBAC", Some("AC3"), &[catalog::NIST_AC_3]);
defender_check!(DEF_AC6, def_ac6, "CX-AZ-DEF-AC6", "An identity has more access than it needs", Some("AC6"), &[catalog::NIST_AC_6]);
defender_check!(DEF_AC22, def_ac22, "CX-AZ-DEF-AC22", "A resource is open to the public", Some("AC22"), &[catalog::NIST_AC_22]);
defender_check!(DEF_AU12, def_au12, "CX-AZ-DEF-AU12", "Audit logging is off", Some("AU12"), &[catalog::NIST_AU_12]);
defender_check!(DEF_CP9, def_cp9, "CX-AZ-DEF-CP9", "Recovery protection is off", Some("CP9"), &[catalog::NIST_CP_9]);
defender_check!(DEF_IA2, def_ia2, "CX-AZ-DEF-IA2", "Weaker authentication is allowed", Some("IA2"), &[catalog::NIST_IA_2]);
defender_check!(DEF_SC7, def_sc7, "CX-AZ-DEF-SC7", "A resource is reachable from networks it shouldn't be", Some("SC7"), &[catalog::NIST_SC_7]);
defender_check!(DEF_SI4, def_si4, "CX-AZ-DEF-SI4", "A monitoring plan is off", Some("SI4"), &[catalog::NIST_SI_4]);
defender_check!(DEF_SI2, def_si2, "CX-AZ-DEF-SI2", "Software or a system has a known flaw that needs updating", Some("SI2"), &[catalog::NIST_SI_2]);
defender_check!(DEF_SC8, def_sc8, "CX-AZ-DEF-SC8", "Data in transit isn't required to be encrypted", Some("SC8"), &[catalog::NIST_SC_8]);
defender_check!(DEF_SC28, def_sc28, "CX-AZ-DEF-SC28", "Data at rest isn't encrypted as recommended", Some("SC28"), &[catalog::NIST_SC_28]);
defender_check!(DEF_SI3, def_si3, "CX-AZ-DEF-SI3", "Malware protection is missing or out of date", Some("SI3"), &[catalog::NIST_SI_3]);
defender_check!(DEF_IA5, def_ia5, "CX-AZ-DEF-IA5", "A credential or key is exposed or unmanaged", Some("IA5"), &[catalog::NIST_IA_5]);
defender_check!(DEF_CM6, def_cm6, "CX-AZ-DEF-CM6", "A configuration setting isn't managed", Some("CM6"), &[catalog::NIST_CM_6]);
defender_check!(DEFENDER_OTHER, def_other, "CX-AZ-DEF-001", "A Microsoft Defender for Cloud recommendation has no matching control", None, &[]);
