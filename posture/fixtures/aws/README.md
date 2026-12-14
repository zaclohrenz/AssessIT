# Synthetic AWS fixtures

Invented to test parsing and checks offline. Not from a real account. File names follow the dataset
catalog (`aws__account_summary.json`, `aws__regions.json`, `aws__security_groups__<region>.json`),
in the form the engine hands to checks after the XML is converted.

Expected result: 4 findings: root has no MFA, root has an access key, one security group opens SSH
in us-east-1, and one opens every port over IPv6 in eu-west-1.
