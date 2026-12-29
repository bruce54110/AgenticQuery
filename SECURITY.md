# Security Policy

## Supported Versions

Only the latest `0.x` minor release receives security fixes during early development.

## Reporting a Vulnerability

Please do **not** open public issues for vulnerabilities. Report privately via GitHub Private Vulnerability Reporting on the repository's **Security → Advisories → Report a vulnerability** page.

Include affected versions, reproduction steps, and impact. We aim to acknowledge reports within 72 hours.

## Operational Guidance

- Always use a **read-only MySQL account** for running `agentic-query`.
- Passwords must be supplied through environment variables (default `AI_SEARCH_MYSQL_PASSWORD`), never on the command line or in files committed to Git.
- `agentic-query` mounts MySQL with `ATTACH ... (TYPE mysql, READ_ONLY)` and binds all values as query parameters.
