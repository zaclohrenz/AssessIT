# Cloud posture

Read-only checks across Google Cloud, Microsoft Entra, Azure subscriptions (with Defender for Cloud
when the account can read it) and AWS. They are built into AssessIT
(Rust, `src-tauri/src/posture/`) and run from its **Cloud posture** page. Every request is declared in the
code, shown as it runs, and logged. Every finding links to the line of code that produced it.

**What it sends, in plain language:** [COMMANDS.md](COMMANDS.md). It is generated from the code and checked
by a test, so it cannot drift from what the app does.

## Where things are

```
src-tauri/src/posture/
  engine.rs      the check engine: Dataset, request guard, paging, XML, fixtures, run
  google.rs      Google Cloud: requests, scopes, checks, browser sign-in
  microsoft.rs   Entra ID (Graph GET only): requests, checks, browser sign-in
  azure.rs       Azure subscriptions (Azure Resource Manager GET only, plus Defender for Cloud when available)
  report.rs      the ranked report and the PDF (printpdf, bundled Roboto font): the page only draws it
  aws.rs         AWS (query API, SigV4, no CLI or SDK): requests, checks
  auth.rs        PKCE sign-in with a 127.0.0.1 listener, SigV4 signing
  catalog.rs     the CIS controls the checks refer to, and how priority comes from their level
  store.rs       the SQLite writer (schema in docs/DATABASE.md)
  mod.rs         the commands the page calls, and the read-only reader
posture/
  COMMANDS.md    every request, in plain language (generated)
  fixtures/      synthetic data for "Try with sample data" and the tests
  docs/          ADD_A_CHECK.md, DATABASE.md, DATA_FORMAT.md
```

## Where the rating and the control references come from

Nobody rates findings by hand. Each check names the published controls it relates to (`catalog.rs`), and a
finding's rating is the standard's own level for them:

- **Level 1**: the baseline everyone should meet. Any control the check maps to is a CIS Level 1 control, or is
  in NIST's Low baseline.
- **Level 2**: extra hardening. All its controls are CIS Level 2, or first appear in NIST's Moderate baseline.
- **Not rated**: no published control maps to the check yet. It is still reported, and ranked after the rated ones.

Sources:

- **CIS Benchmarks** (<https://www.cisecurity.org/cis-benchmarks>) for GCP, Google Workspace, AWS and Microsoft 365
  where CIS has a matching control. Each control has a CIS profile, Level 1 or Level 2.
- **NIST SP 800-53 Rev 5** (<https://csrc.nist.gov/pubs/sp/800/53/r5/upd1/final>) for the checks CIS has no control
  for, such as app credential hygiene in Entra. NIST's Low, Moderate and High baselines are in SP 800-53B, and are
  published as data at <https://github.com/usnistgov/oscal-content>. NIST's publications are US government work and
  free to use. We use Low as Level 1 and Moderate as Level 2.

This project contains only references (framework, version, control number, level) and short titles in our own
words. It does not include benchmark text, and it does not use or bundle data, check names or rules from other
scanners such as Prowler, ScoutSuite or Microsoft's tools. Check the CIS numbers and levels against your
licensed copy of the benchmark; the benchmarks are CIS's, used under their terms.

Each finding also links to the vendor's own page on how to fix it (`doc` on the check).

## Transparency

- Each request is a `Dataset` in `google.rs`, `microsoft.rs` or `aws.rs`. The guard in `engine.rs` allows only
  those, so anything else stops the scan before it leaves the machine. AWS datasets also pin the API action.
- Each scan writes `commands.log` (time, status, exact request), the raw responses, and `findings.json` next to
  its SQLite database.
- Each finding carries `source_url`, a link to the check in the release of AssessIT that ran it.
- A check can read only the datasets it lists in `reads`. Anything else is an error, which the tests catch.

## Tests

```
cd src-tauri && cargo test posture
UPDATE_COMMANDS=1 cargo test commands_page   # rewrite COMMANDS.md after changing a dataset or check
```

The tests run every check on the fixtures, compare the findings with `fixtures/expected_findings.json` (rewrite it
with `UPDATE_GOLDEN=1 cargo test findings_on_the_sample_files` after a deliberate change), and cover the guard, SigV4 (against AWS's published test vector),
PKCE, the sign-in redirect, paging and the database.

## Status

- Offline: fixtures give 9 Google, 12 Entra, 12 Azure and 4 AWS findings.
- No false all-clears: a failed read is listed and the report says INCOMPLETE. Entra also checks first that the
  signed-in account holds an active Global Reader or Global Administrator role (an expired or unactivated
  role does not count) and stops before reading anything if not.
- Live: not yet run against real accounts. The REST paths and field names come from the public API references.
  Unknown until a live run: whether your Workspace policy allows the Admin SDK scope, and whether field names match.
- Azure subscriptions: the Microsoft button signs in once: Azure's management token is requested from the Entra sign-in's refresh token, and the browser opens again only if Microsoft refuses that. It scans every
  enabled subscription the account can read. It needs the Reader role (Security Reader adds Defender). If the
  account sees no subscription, or a read is refused, the report says INCOMPLETE instead of clean. Defender for
  Cloud recommendations are listed as findings of their own. Microsoft's severity is shown in the evidence and is
  not our rating; a recommendation is rated through the NIST control it maps to (a table in `azure.rs`, our own
  reading of its name) and is Not rated if it isn't in the table. Not covered: per-resource diagnostic settings, guest or disabled accounts that hold roles (that
  needs Graph user reads), and role assignments that are only eligible through Privileged Identity Management.
- AWS: a read-only IAM user's access key (added once in the setup window, kept in a file only you can read), or keys in the environment. The IAM policy to paste is generated from the declared requests. IAM Identity Center is not supported yet.
  MFA, root access keys, security groups open on SSH/RDP). S3 needs region-aware requests and is not checked yet.
