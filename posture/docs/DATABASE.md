# Database

Every run writes to one SQLite file, `out/posture.db` by default. Each run appends rows, so
you can compare runs with SQL. The writer is `src-tauri/src/posture/store.rs`. Keep this file in step with it.

Open it with any SQLite client, or from Python: `sqlite3.connect("out/posture.db")`.

## Tables

| Table | One row per | Key columns |
|---|---|---|
| `runs` | scan run | `run_id`, `package` (checks.google, checks.entra, checks.azure or checks.aws), `mode` (live or fixtures), `commit_hash`, `started_utc`, `finished_utc`, `finding_count`, `error_count` |
| `checks` | check, as it was in the latest run | `check_id`, `provider`, `scope`, `priority` (P1 = Level 1, P2 = Level 2, NR = no published control), `title`, `origin`, `doc_url` (vendor how-to-fix page), `controls`, `module`, `function`, `line`, `description` (the rule text) |
| `controls` | published control a check refers to | `framework`, `version`, `control_id`, `level` (1 or 2: CIS profile, or NIST Low = 1, Moderate = 2), `title` (our own words) |
| `check_controls` | link between a check and a control | `check_id`, `framework`, `version`, `control_id` |
| `check_runs` | check and scope, per run | `run_id`, `check_id`, `scope`, `outcome` (ok or error), `finding_count` |
| `findings` | failed result, per run | `run_id`, `check_id`, `provider`, `priority`, `resource`, `evidence`, `command` (the requests the check read), `source_url` (line of code at this commit), `controls` |
| `coverage` | control, per run | `run_id`, `framework`, `version`, `control_id`, `check_ids` (the checks that refer to it) |
| `errors` | failed read, per run | `run_id`, `label` (dataset and scope), `message` |
| `requests` | HTTP request, per run | `run_id`, `method`, `url`, `status` (OK or the failure) |

Only failed results become findings. Passing objects appear in `check_runs` through
`finding_count`, which is zero for a pass.

## Useful queries

Open P1 findings from the latest run:

```sql
SELECT check_id, resource, evidence
FROM findings
WHERE run_id = (SELECT MAX(run_id) FROM runs) AND priority = 'P1'
ORDER BY check_id, resource;
```

controls the latest run's checks refer to, for one framework:

```sql
SELECT control_id, check_ids
FROM coverage
WHERE run_id = (SELECT MAX(run_id) FROM runs) AND framework = 'CIS GCP'
ORDER BY control_id;
```

Findings that changed between the last two runs:

```sql
SELECT 'new' AS change, check_id, resource FROM findings
WHERE run_id = (SELECT MAX(run_id) FROM runs)
EXCEPT
SELECT 'new', check_id, resource FROM findings
WHERE run_id = (SELECT MAX(run_id) - 1 FROM runs);
```

## Adding a column or table

Change `SCHEMA` in `store.rs` and this file together. Use `CREATE TABLE IF NOT EXISTS`
so an older database still opens. A change to a derived table (checks, controls, coverage) bumps `PRAGMA user_version`
in `record_run`, which drops and rebuilds them; findings and runs are kept. Add a column only at the end, and give it a default.
