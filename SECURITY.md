# Security Policy

VelaOS is an early-stage research and operating-system engineering project and currently comes with **no security or stability guarantees**. Even so, we take vulnerability reports seriously and appreciate responsible disclosure.

## Supported Versions

Only the latest commit on the `main` branch is actively maintained.

| Branch / Version | Supported |
| :--- | :--- |
| `main` (latest) | Yes |
| Older commits / snapshots | No |

## Reporting a Vulnerability

**Please do not open a public GitHub issue for security vulnerabilities or exploit details.**

Instead, report potential issues privately through one of the following channels:

1. **GitHub Security Advisories** (preferred): open a private report on the [VelaOS Security tab](https://github.com/dengabrielyan/VelaOS/security/advisories/new).
2. **Direct contact**: reach out to the maintainer ([@dengabrielyan](https://github.com/dengabrielyan)) using the contact details listed on their GitHub profile.

### What to Include

- The affected subsystem or crate (e.g., `kernel-v3`, `elf-user`, `net-stack`, `gui`)
- The exact commit hash or build identifier
- Minimal reproduction steps or QEMU configuration
- Expected vs. actual behavior and potential impact

Please avoid attaching secrets, private keys, personal data or third-party proprietary binaries.
