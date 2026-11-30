# Security policy

## Reporting a vulnerability

Please report security issues privately through GitHub's "Report a vulnerability" (Security → Advisories) on this
repository instead of opening a public issue. Include steps to reproduce and the affected version. You will get an
acknowledgement within 3 business days.

## Scope

In scope: the SeeAgents desktop app, its local HTTP API on `127.0.0.1`, the CLI, the MCP server, and the installers.
Especially interesting: anything that lets a web page or another local user read session content or account tokens,
execute commands through the API, or make SeeAgents send data off the machine.

## Design guarantees

- Loopback-only API with Host-header validation and a required `X-SeeAgents` header on non-GET requests.
- Every `/api` request (reads included, except `/api/health`) needs this user's API token from
  `<data dir>/api-token` (mode 0600), so other accounts on the same computer cannot use the API.
  UI pages also refuse to be framed (`X-Frame-Options: DENY`, `frame-ancestors 'none'`).
- Credential files (`store.json`, `remote.json`, `api-token`) are created owner-only from the first byte.
- Agent logs are opened read-only; displayed text is passed through secret redaction.
- Account tokens are stored only in the local data folder or the OS credential vault and are only sent to the
  provider that issued them.
- No telemetry by default.

## Supported versions

Only the latest released version receives security fixes.
