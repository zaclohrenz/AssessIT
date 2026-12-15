# Data format

What a scan leaves in its output folder (AssessIT's data folder, `posture/scans/<provider>/`) and in
`posture.db` next to it. The database is described in [DATABASE.md](DATABASE.md).

## Raw

`raw/<dataset>.json`: what the provider returned for each read, one file per dataset and scope, with `.` in
the dataset name written as `__` (for example `gcp__firewalls__sample-project-1.json`). Nothing is interpreted.
AWS answers in XML; the file holds it converted to plain JSON.

`commands.log` has one line per request: UTC time, status (`OK`, `FAILED`, `GET`, `POST`, `FIXTURE`), exact
request. A failed read is also written to `_errors.json` as `label: message`, and the scan carries on.

## Findings

`findings.json` is a list with one object per failed check:

| Field | Meaning |
|---|---|
| `native_id` | Check ID, for example `CX-GCP-FW-001`. Stable. |
| `provider` | `google-workspace`, `google-cloud`, `entra` or `aws` |
| `title` | Check name, one line |
| `priority` | `P1` (Level 1), `P2` (Level 2) or `NR` (no published control maps to the check). Taken from the standards' level for the mapped controls (CIS profile, or NIST Low/Moderate baseline); nobody rates it by hand. |
| `resource` | What the finding is about: project/firewall, project/bucket, service account email, user email |
| `evidence` | The exact values that triggered the check, as a sentence |
| `command` | The requests the check read |
| `source_file`, `source_line` | The check's entry in the Rust source, relative to `src-tauri/` |
| `source_url` | A link to that line in the release of AssessIT that ran it |
| `doc_url` | The vendor's page on how to fix it |
| `controls` | The CIS controls the check maps to, for example `CIS GCP 4.0 3.6` |

## Unified view

`unify/items.csv` lists plain-language items with the native check ID for each provider
(`ItemID, Item, GoogleID, AWSID, MicrosoftID`). It is the planned join between providers; nothing reads it yet.
