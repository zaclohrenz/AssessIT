// Cloud posture: shapes the rows Rust reads from the posture tool's posture.db (docs/DATABASE.md there)
// into what the page shows. Pure and read-only: no I/O, no network.

export interface PostureRun { run_id: number; package: string; mode: string; commit_hash: string | null; started_utc: string }
export interface PostureFinding {
  check_id: string; title: string; provider: string; priority: string;
  resource: string | null; evidence: string | null; command: string | null; source_url: string | null;
  /** The vendor's own page on how to fix it. */
  fix_url: string | null;
}
export interface PostureControl { check_id: string; framework: string; version: string; control_id: string }
export interface PostureCoverage { framework: string; version: string; /** How many CIS controls the checks refer to. */ checked: number }
export interface PostureReadError { label: string; message: string }
export interface PostureData { path: string; runs: PostureRun[]; findings: PostureFinding[]; controls: PostureControl[]; coverage: PostureCoverage[]; errors: PostureReadError[]; report: CloudReport }

export interface FindingRow extends PostureFinding { controls: string[] }
export interface ProviderView { id: string; label: string; p1: FindingRow[]; p2: FindingRow[]; nr: FindingRow[] }
export type CoverageRow = PostureCoverage;

/** What the figure means, said once next to the numbers so nobody reads it as "% compliant" or "% of the benchmark". */
export const COVERAGE_NOTE =
  "These are the controls the checks refer to. It is not a share of the whole benchmark, and it says nothing about whether your environment passes them.";

// ---- running a scan ----

const REPO = "https://github.com/zaclohrenz/AssessIT";

/** Links to this release's copy of the posture code. Each scan's source links use the same tag. */
export function postureLinks(version: string) {
  const tag = `v${version.replace(/^v/, "")}`;
  return {
    commands: `${REPO}/blob/${tag}/posture/COMMANDS.md`,
    source: `${REPO}/tree/${tag}/posture`,
  };
}

export interface ScanButton {
  /** The id Rust accepts. */
  id: "google" | "microsoft" | "aws";
  label: string;
  covers: string;
  /** What the person will see happen when they press it, said before they press it. */
  how: string;
  logo: "gcp" | "azure" | "aws";
}

export const SCAN_BUTTONS: ScanButton[] = [
  { id: "aws", label: "AWS", covers: "IAM root account and security groups", how: "Opens the AWS console sign-in page in your browser, the same one the AWS CLI uses. Only reads. Works for the root user, IAM users with the SignInLocalDevelopmentAccess policy, and federated sign-in (not IAM Identity Center yet).", logo: "aws" },
  { id: "google", label: "Google Cloud", covers: "Cloud projects", how: "Opens Google's own sign-in page in your browser. Only reads: the app sends read requests, though Google's sign-in grants a token that could write, so use an account with a Viewer role.", logo: "gcp" },
  { id: "microsoft", label: "Microsoft Azure", covers: "Entra ID, and Azure subscriptions with Defender for Cloud", how: "Opens Microsoft's own sign-in page in your browser once, and reuses it for Azure. Read-only access. Needs Global Reader (or Global Administrator) for Entra and Reader on the subscriptions for Azure.", logo: "azure" },
];

export const CIS_URL = "https://www.cisecurity.org/cis-benchmarks";

/** Keeps the live request list from growing without bound. */
export const LOG_LIMIT = 400;
export const pushLog = (log: string[], line: string) => [...log, line].slice(-LOG_LIMIT);

// ---- the report ----

export type Tone = "ok" | "warn" | "bad";

export type PriTone = Tone | "muted";

/** Level 1 is red and Level 2 is yellow, as on the assessment report. Findings with no CIS control are grey. */
export const priorityTone = (priority: string): PriTone => (priority === "P1" ? "bad" : priority === "P2" ? "warn" : "muted");

/** The code the database stores (P1, P2, NR) and what it stands for. */
export const priorityLabel = (priority: string) => (priority === "P1" ? "Level 1" : priority === "P2" ? "Level 2" : "Not rated");
export const PRIORITY_MEANING: Record<string, string> = {
  P1: "The baseline every organization should meet: a CIS Level 1 control, or one in NIST's Low baseline",
  P2: "Extra hardening: a CIS Level 2 control, or one that first appears in NIST's Moderate baseline",
  NR: "No published control maps to this check yet, so it has no rating",
};
export const PRIORITY_NOTE =
  "The rating comes from the standards, not from us. Each check refers to published controls: CIS Benchmark controls where CIS has one, otherwise NIST SP 800-53 Rev 5. A finding is Level 1 if any of its controls is CIS Level 1 or in NIST's Low baseline, and Level 2 if they are all CIS Level 2 or NIST Moderate. Findings are ranked by that level first, then by how many resources they affect.";

/** "2026-12-07 21:34 UTC": the same text in the app and the PDF, whatever the reader's time zone. */
export function fmtRun(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return `${d.toISOString().slice(0, 10)} ${d.toISOString().slice(11, 16)} UTC`;
}

export interface Contributor {
  check_id: string;
  title: string;
  provider: string;
  priority: string;
  count: number;
  /** Share of all open findings, 0 to 100. */
  share: number;
  resources: string[];
  controls: string[];
}

export interface RunInfo { label: string; mode: string; when: string; commit: string }

/** The ranked report. It is built in Rust (src-tauri/src/posture/report.rs); the page only draws it. */
export interface CloudReport {
  tone: Tone;
  headline: string;
  total: number;
  p1: number;
  p2: number;
  nr: number;
  /** Reads that failed. Anything here means the findings may be missing some. */
  errors: PostureReadError[];
  incomplete: boolean;
  /** Highest first. */
  findings: FindingRow[];
  /** The checks behind the findings, biggest first. */
  contributors: Contributor[];
  providers: ProviderView[];
  coverage: CoverageRow[];
  runs: RunInfo[];
  /** When the most recent scan in this report ran. */
  latest_run: string;
  /** Every scan in the report ran on the sample files, not a real account. */
  sample: boolean;
}

export const cloudReport = (d: PostureData): CloudReport => d.report;

/** The cloud a finding belongs to, from the provider id stored with it. Entra and Azure are both Microsoft but are scanned and permissioned separately. */
export const CLOUD_LABEL: Record<string, string> = {
  "google-cloud": "GCP",
  entra: "Entra",
  azure: "Azure",
  "google-workspace": "Workspace",
  aws: "AWS",
};
