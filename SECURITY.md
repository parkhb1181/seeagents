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

- Loopback-only API with Host-header validation and a required `X-SeeAgents` header on requests other than GET and HEAD.
- Every `/api` request (reads included) needs this user's API token from `<data dir>/api-token` (mode 0600), or a
  session the UI got with a one-time ticket, so other accounts on the same computer cannot use the API. Four paths have
  their own rules instead: `/api/health` is public, `/api/oauth/google/callback` checks the OAuth state, and
  `/api/auth/exchange` and `/api/terminal/ws` each take a single-use ticket that only a request with the token gets.
  UI pages also refuse to be framed (`X-Frame-Options: DENY`, `frame-ancestors 'none'`).
- Credential files (`store.json`, `remote.json`, `api-token`) are created owner-only from the first byte.
- Agent logs are opened read-only; displayed text is passed through secret redaction unless you turn it off
  in Settings.
- Account tokens are stored only in the local data folder or the OS credential vault and are only sent to the
  provider that issued them.
- No telemetry by default.

## Known limits of phone access

- **Same Wi-Fi (LAN) access is plain HTTP and off by default.** An active attacker on that network
  can alter the phone page and take the pairing secret or device key. Turn it on only on a
  network you trust.
- **A relay serves the phone page.** Messages through the relay are end-to-end encrypted, but the
  page that holds the device key is loaded from the relay's origin, so whoever controls the relay
  (or its TLS certificate) could ship a modified page and recover the key. Use only a relay you run
  or trust. Serving the phone client from an independent origin or as a signed app would remove
  this trust; it is not done yet.

- **Direct access puts a page on the internet.** With it on, anyone who knows the computer's
  `*.ts.net` address reaches the relay that runs inside SeeAgents: the phone page, and rate-limited
  endpoints that answer only paired phones. It serves this computer's id alone, and the local API
  is never published. TLS ends on your computer. The address is off by default, and closes when you
  turn it off or quit; after a crash it can stay up, leading nowhere, until SeeAgents starts again.

## Supported versions

Only the latest released version receives security fixes.
