# Synthetic Google fixtures

These files are invented to test the parsing and checks offline. They are not from any real tenant.
File names follow the dataset catalog: `gcp__projects.json`, `gcp__project_iam__<project>.json`,
`gcp__firewalls__<project>.json`, `gcp__service_accounts__<project>.json`,
`gcp__sa_keys__<email>.json`, `gcp__buckets__<project>.json`, `gcp__bucket__<name>.json`,
`gcp__bucket_iam__<name>.json`.

Expected result: 7 findings (see `expected_findings.json`). Google Workspace is not scanned: Google's public sign-in client refuses the directory scope.
