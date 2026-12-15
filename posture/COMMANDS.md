# What the posture scans run

This page is generated from the code and checked by a test, so it matches what the app can do.

## What it never does

- **Nothing is changed.** Every request is a read: `GET`, plus one Google `POST` that reads an IAM policy
  because that API takes a request body. Each request is checked against the lists below before it is sent. A
  request that is not on a list stops the scan. AWS requests also pin the API action, so `DeleteUser` or
  `AuthorizeSecurityGroupIngress` cannot be sent even though they use the same address.
- **No command-line tools.** It never runs `gcloud`, `az`, `aws`, PowerShell or any other program. The scans
  are built into AssessIT and call the provider's web API directly. Each section below names the source file.
- **Results stay on your machine.** Findings go to a SQLite file in AssessIT's data folder. The only
  destinations it connects to are the provider hostnames below (and Google's or Microsoft's sign-in page).
  Nothing is sent to AssessIT, to GitHub or to anyone else.
- **Every scan is logged.** Each request is shown as it runs and written, with its result, to `commands.log`.
  Every finding records the exact requests it read and links to the line of code that decided it.

## Google Cloud

Source: [`src-tauri/src/posture/google.rs`](../src-tauri/src/posture/google.rs)

**Sign-in.** Your browser opens Google's own sign-in page (the Cloud Platform scope and the read-only Admin SDK directory users scope, through a sign-in client you create in your own Google Cloud project). The code returns to a listener on 127.0.0.1 on your machine.

**Requests it can send** (this is the whole list):

| Request | What it reads | Used by |
|---|---|---|
| `GET https://cloudresourcemanager.googleapis.com/v1/projects` | Resource Manager projects.list | scope listing |
| `POST https://cloudresourcemanager.googleapis.com/v1/projects/<project>:getIamPolicy` | Resource Manager projects.getIamPolicy (read-only, POST because it takes a body) | CX-GCP-IAM-001, CX-GCP-IAM-002 |
| `GET https://compute.googleapis.com/compute/v1/projects/<project>/global/firewalls` | Compute firewalls.list | CX-GCP-FW-001 |
| `GET https://iam.googleapis.com/v1/projects/<project>/serviceAccounts` | IAM serviceAccounts.list | scope listing |
| `GET https://iam.googleapis.com/v1/projects/<project>/serviceAccounts/<service_account>/keys?keyTypes=USER_MANAGED` | IAM serviceAccounts.keys.list, user-managed only | CX-GCP-SA-001 |
| `GET https://storage.googleapis.com/storage/v1/b?project=<project>` | Cloud Storage buckets.list | scope listing |
| `GET https://storage.googleapis.com/storage/v1/b/<bucket>` | Cloud Storage buckets.get | CX-GCP-STG-002 |
| `GET https://storage.googleapis.com/storage/v1/b/<bucket>/iam` | Cloud Storage buckets.getIamPolicy | CX-GCP-STG-001 |
| `GET https://admin.googleapis.com/admin/directory/v1/users?customer=my_customer&maxResults=500&projection=full` | Admin SDK Directory users.list for the whole customer (only with a Workspace client added) | GWS-ADM-001, GWS-ADM-002, GWS-USR-001 |

**Checks:**

| ID | CIS level | Check |
|---|---|---|
| CX-GCP-FW-001 | Level 2 | Firewall rule opens admin ports (22 or 3389) to 0.0.0.0/0 |
| CX-GCP-IAM-001 | Level 1 | Project grants a role to allUsers or allAuthenticatedUsers |
| CX-GCP-IAM-002 | Level 2 | Primitive role (Owner or Editor) granted on a project |
| CX-GCP-SA-001 | Level 1 | Service account has a user-managed key |
| CX-GCP-STG-001 | Level 1 | Bucket grants a role to allUsers or allAuthenticatedUsers |
| CX-GCP-STG-002 | Level 1 | Bucket does not enforce public access prevention |
| GWS-ADM-001 | Level 1 | Super admin count is outside the range 2 to 4 |
| GWS-ADM-002 | Level 1 | Super admin is not enrolled in 2-step verification |
| GWS-USR-001 | Level 1 | Active non-admin users not enrolled in 2-step verification |

## Microsoft Entra ID

Source: [`src-tauri/src/posture/microsoft.rs`](../src-tauri/src/posture/microsoft.rs)

**Sign-in.** Your browser opens Microsoft's own sign-in page (read-only Graph scopes), using the sign-in app built into AssessIT, or an app you registered yourself (Settings → Microsoft sign-in app). The code returns to a listener on 127.0.0.1 on your machine.

**Requests it can send** (this is the whole list):

| Request | What it reads | Used by |
|---|---|---|
| `GET https://graph.microsoft.com/v1.0/identity/conditionalAccess/policies` | Graph conditionalAccess policies (who they apply to and what they require) | CX-ENT-006, CX-ENT-007, CX-ENT-008, CX-ENT-009, CX-ENT-010 |
| `GET https://graph.microsoft.com/v1.0/policies/authorizationPolicy` | Graph authorizationPolicy (user consent and guest access settings) | CX-ENT-012, CX-ENT-013 |
| `GET https://graph.microsoft.com/v1.0/roleManagement/directory/roleDefinitions?%24select=id%2CdisplayName%2CtemplateId` | Graph directory role definitions (names only) | CX-ENT-011 |
| `GET https://graph.microsoft.com/v1.0/roleManagement/directory/roleAssignments?%24expand=principal` | Graph active directory role assignments, with who holds each | CX-ENT-011 |
| `GET https://graph.microsoft.com/v1.0/me/transitiveMemberOf/microsoft.graph.directoryRole?%24select=displayName` | Graph: the directory roles the signed-in account holds right now (checked before the scan starts) | access check before the scan |
| `GET https://graph.microsoft.com/v1.0/policies/authenticationMethodsPolicy/authenticationMethodConfigurations/email` | Graph authenticationMethodConfigurations, email method | CX-ENT-001 |
| `GET https://graph.microsoft.com/v1.0/applications?%24select=id%2CdisplayName%2CpasswordCredentials%2CkeyCredentials` | Graph applications, credential fields only | CX-ENT-002, CX-ENT-003 |
| `GET https://graph.microsoft.com/v1.0/servicePrincipals?%24select=id%2CappId%2CdisplayName%2CappOwnerOrganizationId%2CappRoles%2CpasswordCredentials%2CkeyCredentials` | Graph servicePrincipals, credential and consent fields | CX-ENT-002, CX-ENT-003, CX-ENT-004, CX-ENT-005 |
| `GET https://graph.microsoft.com/v1.0/oauth2PermissionGrants` | Graph oauth2PermissionGrants (delegated consent) | CX-ENT-004, CX-ENT-005 |

**Checks:**

| ID | CIS level | Check |
|---|---|---|
| CX-ENT-001 | Level 2 | Email one-time codes for external identities are not explicitly set |
| CX-ENT-002 | Level 1 | Application uses a password credential |
| CX-ENT-003 | Level 1 | Latest app credential ends within one month, or has ended |
| CX-ENT-004 | Level 2 | Non-Microsoft app holds a ReadWrite or Mail permission |
| CX-ENT-005 | Level 1 | Grant to legacy Azure AD Graph |
| CX-ENT-006 | Level 1 | No enforced Conditional Access policy requires MFA for administrators |
| CX-ENT-007 | Level 1 | No enforced Conditional Access policy requires MFA for all users |
| CX-ENT-008 | Level 1 | No enforced Conditional Access policy blocks legacy authentication |
| CX-ENT-009 | Level 1 | No enforced sign-in risk policy |
| CX-ENT-010 | Level 1 | No enforced user risk policy |
| CX-ENT-011 | Level 1 | Global Administrator count is outside two to four |
| CX-ENT-012 | Level 2 | Users can consent to apps accessing company data |
| CX-ENT-013 | Level 1 | Guest users have the same directory access as members |

## Azure subscriptions (Azure Resource Manager, with Defender for Cloud when available)

Source: [`src-tauri/src/posture/azure.rs`](../src-tauri/src/posture/azure.rs)

**Sign-in.** No second sign-in in the usual case: the refresh token from the Entra sign-in is traded for Azure's management token (read-only `user_impersonation`). If Microsoft refuses that, your browser opens Microsoft's sign-in page once more, and the code returns to a listener on 127.0.0.1 on your machine. The account needs the Reader role on the subscriptions; Defender for Cloud results are read too if it can, and skipped with a note in the log if it can't.

**Requests it can send** (this is the whole list):

| Request | What it reads | Used by |
|---|---|---|
| `GET https://management.azure.com/subscriptions?api-version=2022-12-01` | ARM: the subscriptions the signed-in account can see | CX-AZ-DEF-001, CX-AZ-DEF-AC2, CX-AZ-DEF-AC22, CX-AZ-DEF-AC3, CX-AZ-DEF-AC6, CX-AZ-DEF-AU12, CX-AZ-DEF-CM6, CX-AZ-DEF-CP9, CX-AZ-DEF-IA2, CX-AZ-DEF-IA5, CX-AZ-DEF-SC28, CX-AZ-DEF-SC7, CX-AZ-DEF-SC8, CX-AZ-DEF-SI2, CX-AZ-DEF-SI3, CX-AZ-DEF-SI4, CX-AZ-IAM-001 |
| `GET https://management.azure.com/subscriptions/<subscription>/providers/Microsoft.Authorization/roleAssignments?api-version=2022-04-01` | ARM role assignments in one subscription | CX-AZ-IAM-001, CX-AZ-IAM-002 |
| `GET https://management.azure.com/subscriptions/<subscription>/providers/Microsoft.Storage/storageAccounts?api-version=2023-01-01` | ARM storage accounts in one subscription | CX-AZ-STG-001, CX-AZ-STG-002, CX-AZ-STG-003 |
| `GET https://management.azure.com/subscriptions/<subscription>/providers/Microsoft.KeyVault/vaults?api-version=2023-07-01` | ARM key vaults in one subscription | CX-AZ-KV-001, CX-AZ-KV-002, CX-AZ-KV-003, CX-AZ-KV-004 |
| `GET https://management.azure.com/subscriptions/<subscription>/providers/Microsoft.Security/assessments?api-version=2021-06-01&%24expand=metadata` | Defender for Cloud assessments in one subscription (skipped if Defender isn't available to the account) | CX-AZ-DEF-001, CX-AZ-DEF-AC2, CX-AZ-DEF-AC22, CX-AZ-DEF-AC3, CX-AZ-DEF-AC6, CX-AZ-DEF-AU12, CX-AZ-DEF-CM6, CX-AZ-DEF-CP9, CX-AZ-DEF-IA2, CX-AZ-DEF-IA5, CX-AZ-DEF-SC28, CX-AZ-DEF-SC7, CX-AZ-DEF-SC8, CX-AZ-DEF-SI2, CX-AZ-DEF-SI3, CX-AZ-DEF-SI4 |

**Checks:**

| ID | CIS level | Check |
|---|---|---|
| CX-AZ-DEF-001 | Not rated | A Microsoft Defender for Cloud recommendation has no matching control |
| CX-AZ-DEF-AC2 | Level 1 | An account that should be removed or reviewed still has access |
| CX-AZ-DEF-AC22 | Level 1 | A resource is open to the public |
| CX-AZ-DEF-AC3 | Level 1 | Access to a resource isn't enforced through RBAC |
| CX-AZ-DEF-AC6 | Level 2 | An identity has more access than it needs |
| CX-AZ-DEF-AU12 | Level 1 | Audit logging is off |
| CX-AZ-DEF-CM6 | Level 1 | A configuration setting isn't managed |
| CX-AZ-DEF-CP9 | Level 1 | Recovery protection is off |
| CX-AZ-DEF-IA2 | Level 1 | Weaker authentication is allowed |
| CX-AZ-DEF-IA5 | Level 1 | A credential or key is exposed or unmanaged |
| CX-AZ-DEF-SC28 | Level 2 | Data at rest isn't encrypted as recommended |
| CX-AZ-DEF-SC7 | Level 1 | A resource is reachable from networks it shouldn't be |
| CX-AZ-DEF-SC8 | Level 2 | Data in transit isn't required to be encrypted |
| CX-AZ-DEF-SI2 | Level 1 | Software or a system has a known flaw that needs updating |
| CX-AZ-DEF-SI3 | Level 1 | Malware protection is missing or out of date |
| CX-AZ-DEF-SI4 | Level 1 | A monitoring plan is off |
| CX-AZ-IAM-001 | Level 2 | Subscription has more than three Owners |
| CX-AZ-IAM-002 | Level 2 | Service principal holds an administrative role |
| CX-AZ-KV-001 | Level 2 | Key vault uses access policies instead of Azure RBAC |
| CX-AZ-KV-002 | Level 1 | Key vault has no purge protection |
| CX-AZ-KV-003 | Level 1 | Key vault firewall allows all networks |
| CX-AZ-KV-004 | Level 1 | Key vault has no private endpoint |
| CX-AZ-STG-001 | Level 1 | Storage account allows public blob access |
| CX-AZ-STG-002 | Level 2 | Storage account accepts unencrypted (HTTP) requests |
| CX-AZ-STG-003 | Level 1 | Storage account firewall allows all networks |

## AWS

Source: [`src-tauri/src/posture/aws.rs`](../src-tauri/src/posture/aws.rs)

**Sign-in.** AWS has no browser sign-in for apps like this one, so you create a read-only IAM user and an access key for it, once (the setup window walks you through it, and gives you the exact permissions to paste, written from the requests listed below). The key is kept in a file only you can read (the way the AWS CLI keeps its own) and used only to sign each request (AWS Signature Version 4). If `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` are set in the app's environment, those are used instead.

**Requests it can send** (this is the whole list):

| Request | What it reads | Used by |
|---|---|---|
| `GET https://iam.amazonaws.com/?Action=GetAccountSummary&Version=2010-05-08` | IAM GetAccountSummary: counts such as root MFA and root access keys, no user data | CX-AWS-IAM-001, CX-AWS-IAM-002 |
| `GET https://ec2.us-east-1.amazonaws.com/?Action=DescribeRegions&Version=2016-11-15` | EC2 DescribeRegions: the regions enabled for the account | scope listing |
| `GET https://ec2.<region>.amazonaws.com/?Action=DescribeSecurityGroups&Version=2016-11-15&MaxResults=1000` | EC2 DescribeSecurityGroups, one region | CX-AWS-EC2-001 |

**Checks:**

| ID | CIS level | Check |
|---|---|---|
| CX-AWS-EC2-001 | Level 1 | Security group opens admin ports (22 or 3389) to the internet |
| CX-AWS-IAM-001 | Level 1 | Root user has no MFA device |
| CX-AWS-IAM-002 | Level 1 | Root user has an access key |
