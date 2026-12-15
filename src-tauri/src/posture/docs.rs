//! Writes posture/COMMANDS.md: every request the scans can send, in plain language.
//!
//! It is generated from the same Dataset declarations the request guard enforces, so the page cannot say
//! something the code does not do. A test fails if the file is out of date; to rewrite it, run:
//!     UPDATE_COMMANDS=1 cargo test commands_page

use super::engine::Package;
use super::{aws, azure, google, microsoft};

const HEADER: &str = "# What the posture scans run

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
";

struct Section {
    title: &'static str,
    package: &'static Package,
    file: &'static str,
    signin: &'static str,
}

const SECTIONS: &[Section] = &[
    Section { title: "Google Cloud", package: &google::PACKAGE, file: "google.rs",
        signin: "Your browser opens Google's own sign-in page (the Cloud Platform scope and the read-only Admin SDK directory users scope, through a sign-in client you create in your own Google Cloud project). The code returns to a listener on 127.0.0.1 on your machine." },
    Section { title: "Microsoft Entra ID", package: &microsoft::PACKAGE, file: "microsoft.rs",
        signin: "Your browser opens Microsoft's own sign-in page (read-only Graph scopes), using the sign-in app built into AssessIT, or an app you registered yourself (Settings → Microsoft sign-in app). The code returns to a listener on 127.0.0.1 on your machine." },
    Section { title: "Azure subscriptions (Azure Resource Manager, with Defender for Cloud when available)", package: &azure::PACKAGE, file: "azure.rs",
        signin: "No second sign-in in the usual case: the refresh token from the Entra sign-in is traded for Azure's management token (read-only `user_impersonation`). If Microsoft refuses that, your browser opens Microsoft's sign-in page once more, and the code returns to a listener on 127.0.0.1 on your machine. The account needs the Reader role on the subscriptions; Defender for Cloud results are read too if it can, and skipped with a note in the log if it can't." },
    Section { title: "AWS", package: &aws::PACKAGE, file: "aws.rs",
        signin: "AWS has no browser sign-in for apps like this one, so you create a read-only IAM user and an access key for it, once (the setup window walks you through it, and gives you the exact permissions to paste, written from the requests listed below). The key is kept in a file only you can read (the way the AWS CLI keeps its own) and used only to sign each request (AWS Signature Version 4). If `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` are set in the app's environment, those are used instead." },
];

pub fn render() -> String {
    let mut out = String::from(HEADER);
    for s in SECTIONS {
        out.push_str(&format!("\n## {}\n\n", s.title));
        out.push_str(&format!("Source: [`src-tauri/src/posture/{0}`](../src-tauri/src/posture/{0})\n\n", s.file));
        out.push_str(&format!("**Sign-in.** {}\n\n**Requests it can send** (this is the whole list):\n\n", s.signin));
        out.push_str("| Request | What it reads | Used by |\n|---|---|---|\n");
        let placeholders: Vec<(String, String)> = ["project", "service_account", "bucket", "region", "subscription"].iter().map(|k| (k.to_string(), format!("<{k}>"))).collect();
        for ds in s.package.datasets {
            let line = ds.describe(&placeholders, false).replace("%3C", "<").replace("%3E", ">").replace('|', "\\|");
            let mut users: Vec<&str> = s.package.checks.iter().filter(|c| c.reads.contains(&ds.name)).map(|c| c.id).collect();
            users.sort();
            let used = if ds.name.ends_with("myRoles") { "access check before the scan".to_string() } else if users.is_empty() { "scope listing".to_string() } else { users.join(", ") };
            out.push_str(&format!("| `{line}` | {} | {used} |\n", ds.doc));
        }
        out.push_str("\n**Checks:**\n\n| ID | CIS level | Check |\n|---|---|---|\n");
        let mut checks: Vec<_> = s.package.checks.iter().collect();
        checks.sort_by_key(|c| c.id);
        for c in checks {
            out.push_str(&format!("| {} | {} | {} |\n", c.id, super::catalog::level_label(super::catalog::priority_for(c)), c.title));
        }
    }
    out
}
