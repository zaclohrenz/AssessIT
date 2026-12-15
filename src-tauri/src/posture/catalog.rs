//! The published controls our checks refer to. Each is a plain reference (framework, version, number, level)
//! typed in here, with the title in our own words. There is no bundled benchmark text or third-party catalog.
//!
//! The level comes from the standard, never from us:
//! - CIS Benchmarks: the control's own profile. Level 1 is the baseline CIS recommends for everyone, Level 2 is
//!   extra hardening. Check against your licensed copy (cisecurity.org/cis-benchmarks).
//! - NIST SP 800-53 Rev 5, for checks the CIS benchmarks don't cover: Level 1 if the control is in NIST's Low
//!   baseline (SP 800-53B, which applies to every system), Level 2 if it first appears in the Moderate baseline.
//!   NIST's text is US government public domain.
//!
//! A finding's priority comes straight from the level, so nobody rates findings by hand.

use super::engine::Check;

#[derive(Clone, Copy)]
pub struct Reference {
    pub framework: &'static str,
    pub version: &'static str,
    pub id: &'static str,
    /// 1 or 2: the standard's own level (CIS profile, or NIST Low = 1 and Moderate = 2).
    pub level: u8,
    /// Our own short wording, not CIS's text.
    pub title: &'static str,
}

const fn reference(framework: &'static str, version: &'static str, id: &'static str, level: u8, title: &'static str) -> Reference {
    Reference { framework, version, id, level, title }
}

pub const GCP_1_5: Reference = reference("CIS GCP", "5.0.1", "1.5", 1, "Service accounts have only Google-managed keys");
pub const GCP_3_6: Reference = reference("CIS GCP", "5.0.1", "3.6", 2, "SSH is not open to the internet");
pub const GCP_3_7: Reference = reference("CIS GCP", "5.0.1", "3.7", 2, "RDP is not open to the internet");
pub const GWS_1_1_1: Reference = reference("CIS Google Workspace", "1.4.1", "1.1.1", 1, "Between two and four global admins");
pub const GWS_4_1_1_1: Reference = reference("CIS Google Workspace", "1.4.1", "4.1.1.1", 1, "2-step verification enforced for admins");
pub const GWS_4_1_1_3: Reference = reference("CIS Google Workspace", "1.4.1", "4.1.1.3", 1, "2-step verification enforced for all users");
pub const GCP_5_1: Reference = reference("CIS GCP", "5.0.1", "5.1", 1, "Storage buckets are not publicly accessible");
pub const M365_5_2_3_7: Reference = reference("CIS Microsoft 365", "7.0.0", "5.2.3.7", 2, "The email one-time passcode sign-in method is disabled");
pub const M365_1_1_3: Reference = reference("CIS Microsoft 365", "7.0.0", "1.1.3", 1, "Between two and four Global Administrators");
pub const M365_5_1_5_1: Reference = reference("CIS Microsoft 365", "7.0.0", "5.1.5.1", 2, "Users cannot consent to apps on their own");
pub const M365_5_1_6_2: Reference = reference("CIS Microsoft 365", "7.0.0", "5.1.6.2", 1, "Guest access is limited");
pub const M365_5_2_2_1: Reference = reference("CIS Microsoft 365", "7.0.0", "5.2.2.1", 1, "MFA is required for administrative roles");
pub const M365_5_2_2_2: Reference = reference("CIS Microsoft 365", "7.0.0", "5.2.2.2", 1, "MFA is required for all users");
pub const M365_5_2_2_3: Reference = reference("CIS Microsoft 365", "7.0.0", "5.2.2.3", 1, "Legacy authentication is blocked");
pub const M365_5_2_2_6: Reference = reference("CIS Microsoft 365", "7.0.0", "5.2.2.6", 1, "A user risk policy is enabled");
pub const M365_5_2_2_7: Reference = reference("CIS Microsoft 365", "7.0.0", "5.2.2.7", 1, "A sign-in risk policy is enabled");
pub const NIST_AC_2: Reference = reference("NIST SP 800-53", "Rev 5", "AC-2", 1, "Accounts are managed and reviewed");
pub const NIST_AC_3: Reference = reference("NIST SP 800-53", "Rev 5", "AC-3", 1, "Access is enforced");
pub const NIST_AU_12: Reference = reference("NIST SP 800-53", "Rev 5", "AU-12", 1, "Audit records are generated");
pub const NIST_IA_2: Reference = reference("NIST SP 800-53", "Rev 5", "IA-2", 1, "Users are identified and authenticated");
pub const NIST_SI_4: Reference = reference("NIST SP 800-53", "Rev 5", "SI-4", 1, "Systems are monitored");
pub const NIST_SI_2: Reference = reference("NIST SP 800-53", "Rev 5", "SI-2", 1, "Flaws are found and fixed");
pub const NIST_SI_3: Reference = reference("NIST SP 800-53", "Rev 5", "SI-3", 1, "Malicious code is detected");
pub const NIST_CM_6: Reference = reference("NIST SP 800-53", "Rev 5", "CM-6", 1, "Configuration settings are managed");
pub const NIST_SC_28: Reference = reference("NIST SP 800-53", "Rev 5", "SC-28", 2, "Data at rest is protected");
pub const NIST_AC_22: Reference = reference("NIST SP 800-53", "Rev 5", "AC-22", 1, "Publicly accessible content is controlled");
pub const NIST_AC_6: Reference = reference("NIST SP 800-53", "Rev 5", "AC-6", 2, "Least privilege");
pub const NIST_IA_5: Reference = reference("NIST SP 800-53", "Rev 5", "IA-5", 1, "Authenticators (secrets and certificates) are managed");
pub const NIST_SA_22: Reference = reference("NIST SP 800-53", "Rev 5", "SA-22", 1, "No unsupported system components");
pub const NIST_SC_7: Reference = reference("NIST SP 800-53", "Rev 5", "SC-7", 1, "Network boundaries are protected");
pub const NIST_SC_8: Reference = reference("NIST SP 800-53", "Rev 5", "SC-8", 2, "Data in transit is protected");
pub const NIST_CP_9: Reference = reference("NIST SP 800-53", "Rev 5", "CP-9", 1, "Backups and recovery protection");
pub const AWS_2_4: Reference = reference("CIS AWS", "7.1.0", "2.4", 1, "The root user has no access key");
pub const AWS_2_5: Reference = reference("CIS AWS", "7.1.0", "2.5", 1, "The root user has MFA enabled");
pub const AWS_6_3: Reference = reference("CIS AWS", "7.1.0", "6.3", 1, "No security group opens admin ports to 0.0.0.0/0");
pub const AWS_6_4: Reference = reference("CIS AWS", "7.1.0", "6.4", 1, "No security group opens admin ports to ::/0");

/// P1 when any control the check maps to is Level 1, P2 when they are all Level 2, NR when none maps.
pub fn priority_for(check: &Check) -> &'static str {
    if check.refs.iter().any(|c| c.level == 1) {
        "P1"
    } else if check.refs.is_empty() {
        "NR"
    } else {
        "P2"
    }
}

#[cfg(test)]
pub fn level_label(priority: &str) -> &'static str {
    match priority {
        "P1" => "Level 1",
        "P2" => "Level 2",
        _ => "Not rated",
    }
}

/// "CIS GCP 4.0 3.6; CIS GCP 4.0 3.7": the controls a check maps to, the way findings print them.
pub fn controls_for(check: &Check) -> String {
    check.refs.iter().map(|c| format!("{} {} {}", c.framework, c.version, c.id)).collect::<Vec<_>>().join("; ")
}

pub struct CoverageRow {
    pub framework: &'static str,
    pub version: &'static str,
    pub control_id: &'static str,
    pub check_ids: String,
}

/// The distinct controls the package's checks refer to, and which checks. There is no full benchmark list here,
/// so this says what is checked, not what share of a benchmark that is.
pub fn coverage_rows(checks: &[&Check]) -> Vec<CoverageRow> {
    let mut rows: Vec<CoverageRow> = Vec::new();
    for c in checks {
        for r in c.refs {
            match rows.iter_mut().find(|x| (x.framework, x.version, x.control_id) == (r.framework, r.version, r.id)) {
                Some(row) => row.check_ids = format!("{};{}", row.check_ids, c.id),
                None => rows.push(CoverageRow { framework: r.framework, version: r.version, control_id: r.id, check_ids: c.id.into() }),
            }
        }
    }
    rows.sort_by(|a, b| (a.framework, a.version, a.control_id).cmp(&(b.framework, b.version, b.control_id)));
    rows
}
