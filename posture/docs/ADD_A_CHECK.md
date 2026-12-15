# Add or change a check

A check is one Rust function and one `Check` entry, in the provider's file (`google.rs`, `microsoft.rs`,
`aws.rs` under `src-tauri/src/posture/`). The engine does all the reading.

## Steps

1. **Find the endpoint.** If the check needs data the scan does not read yet, add a `Dataset` to the provider's
   `DATASETS`. Use `GET` unless the API needs `POST` for a read (Google's `getIamPolicy`). Only declared datasets
   can be requested. For AWS, set `pin_params: true` and a fixed `Action`.
2. **Write the check.** Put a `const NAME: Check = Check { ... }` right above its function, and add `NAME` to the
   file's `CHECKS` list. Copy an existing one as the template. `line: line!()` makes the finding's source link
   land on the entry.
3. **Describe it.** `description` has three labelled parts: `What it tests:`, `Why it matters:`, `How to fix:`.
   Add the control reference if one applies (for example "CIS GCP 4.0 3.6").
4. **Declare what it reads.** `reads: &["gcp.firewalls"]` lists every dataset the check calls `ctx.get` on.
   Reading anything else is an error.
5. **Return failures.** `ctx.fail("evidence")`, or `ctx.fail_on("evidence", "resource")` to name the resource.
   Return an empty list when the object passes.
6. **Map to controls.** `refs: &[catalog::GCP_3_6, ...]` lists the published controls the rule relates to: a CIS
   Benchmark control, or, where CIS has none, a NIST SP 800-53 Rev 5 control. Add a missing one to `catalog.rs` as
   `reference(framework, version, number, level, short title in your own words)`. The level is the standard's:
   the CIS profile, or for NIST 1 if the control is in the Low baseline and 2 if it first appears in Moderate
   (check the OSCAL baseline profiles). Leave `refs` empty if none applies; the finding is then Not rated. Also set `doc` to the vendor's own how-to-fix page.
7. **Add fixture data** under `posture/fixtures/<provider>/` (file names are the dataset name with `.` as `__`,
   plus `__<scope value>` for scoped datasets), then run the tests and rewrite the commands page:

```
cd src-tauri
cargo test posture              # new findings will differ from fixtures/expected_findings.json: update it deliberately
UPDATE_COMMANDS=1 cargo test commands_page
```

## Rules the tests enforce

- Each check has a unique `id`, a known scope, a vendor how-to-fix link and all three description parts.
- Every dataset a check reads is declared, and the check lists it in `reads`.
- A request outside `DATASETS` is refused at the guard (AWS: also a different `Action`).
- `COMMANDS.md` matches the code.

## Priority

You do not set it. It is the standard's level for the controls in `refs`: Level 1 if any is Level 1, Level 2 if
all are Level 2, Not rated if there are none.

## Bringing in a newer CIS version

Add the new controls to `catalog.rs` with the new version number and point the checks at them. Do not copy
benchmark text or another scanner's data into the repository.
