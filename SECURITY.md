# Security

## Supported versions

Only the latest release receives fixes.

## Reporting a vulnerability

Do not open a public issue. Use GitHub's private vulnerability reporting for this
repository (Security tab, "Report a vulnerability"), or contact the maintainer
directly. Include the version, platform, and a minimal reproducer.

## Scope

This tool sends HTTP requests. Keep in mind:

- `--insecure` disables certificate verification. It exists for staging and test
  environments only.
- Point the tool only at systems you own or are authorized to load test. Running a
  load test against a third party without permission can be illegal and disruptive.
