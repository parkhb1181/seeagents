# SeeAgents local API

The backend is a loopback-only HTTP server that the web UI (and the desktop shell) talk to.
It never proxies model traffic: it reads the agents' own logs (`~/.claude`, `~/.codex`,
`~/.gemini`, read-only) and calls each provider's usage endpoints for quotas.

- Base URL: `http://127.0.0.1:<port>`, API under `/api`. Everything else serves the built web UI
  (unknown paths return `index.html` so the client router can take over).
- Port: **4747**. If it is taken at startup the server binds a free loopback port instead. The
  real port is in `GET /api/health`, `GET /api/meta` and `<data dir>/server.json`
  (`{ port, pid, version, started_at }`, removed on shutdown).
- All bodies are JSON (UTF-8). Timestamps are RFC 3339 UTC.
- Field naming: the older routes use `snake_case`; `settings` and `meta` use `camelCase`
  (as specified in `docs/DESIGN.md` §6).

## Security

Enforced for every request, pages and static files included (`src/security.rs`):

| Rule | Detail | On failure |
|---|---|---|
| Loopback only | The server binds `127.0.0.1`. A non-loopback bind address is refused at startup. | no listener |
| Host allow-list | `Host` must be exactly `127.0.0.1:<port>` or `localhost:<port>` (DNS-rebinding defence). | `403 { "error": "forbidden_host" }` |
| Client header on writes | Every method except `GET` / `HEAD` must send **`X-SeeAgents: 1`** (blocks cross-site form posts). | `403 { "error": "missing_client_header" }` |
| Per-user token | Every `/api/*` request except `/api/health`, `/api/oauth/google/callback` and `/api/auth/exchange` must send **`Authorization: Bearer <token>`**; the token is `<data dir>/api-token` (0600), so other OS users on the machine cannot call the API. The desktop shell opens its windows with `?token=…`; `seeagents open` mints a single-use ticket (`POST /api/auth/ticket`, 60 s) and opens `/?ticket=…`, which the UI trades for the token (`POST /api/auth/exchange {ticket}`) and keeps in its origin's `localStorage`. | `401 { "error": "unauthorized" }` |
| No CORS | No `Access-Control-*` header is ever sent; preflight (`OPTIONS`) requests get `403`. The UI must be loaded from this same origin. | |

Responses also carry `X-Frame-Options: DENY`, `Content-Security-Policy: frame-ancestors 'none'`,
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`,
`Cross-Origin-Resource-Policy: same-origin`, and `Cache-Control: no-store` on `/api/*`.

Client checklist:

```js
const auth = { Authorization: `Bearer ${token}` };
// reads
fetch('/api/board', { headers: auth })
// writes: always add the header
fetch('/api/settings', { method: 'PATCH', headers: { ...auth, 'Content-Type': 'application/json', 'X-SeeAgents': '1' }, body: JSON.stringify(patch) })
```

A dev server on another port (Vite) must proxy `/api` **and rewrite the Host header** to the
backend's (`changeOrigin: true`), otherwise every request is `403 forbidden_host`.

### Caching

| Path | `Cache-Control` | Why |
| --- | --- | --- |
| `/api/*` | `no-store` | session content never lands in a browser/WebView disk cache |
| `/assets/*` | `public, max-age=31536000, immutable` | Vite content-hashes these file names |
| everything else (`/`, `index.html`, SPA routes) | `no-cache` | an updated UI is picked up on the next load |

## Errors

New routes answer `{ "error": "<code>", "message": "<English text>" }` (plus `field` / `code`
for settings). Older routes answer `{ "error": "<text>" }`. Show your own localized text keyed by
`error`; `message` is for logs. Unknown `/api/*` paths: `404 { "error": "not_found" }`.

## Codes, not sentences

Statuses, event kinds and reasons are codes; the UI translates them.

| Where | Values |
|---|---|
| session / subagent `status` | `running` `needs` `failed` `stopped` `done` |
| `writer` | `alive` `absent` `unknown` |
| card line `events[].kind` (board) | `message` `command` `result` `file` `add` `remove` `tool` |
| transcript `events[].kind` (subagent detail) | `user` `assistant` `command` `result` `diff` `tool` |
| `needs.source` | `registry` `approval_event` `heuristic` `question_event` `owned` |
| `needs.kind` | `permission` `question` `unknown` |
| redaction marker inside any text | the literal `[REDACTED]` (render as a "hidden" chip) |

Server-built sentences remain only in the quota advisor (`recommendations[].headline`,
`action_tip`, `reasons[]`, `accounts[].burn_reasons[]`, `timeline[].title` / `detail`) and the
`/api/cook` text. They take `?lang=ko|en|ja|zh-CN` (case-insensitive, region suffix allowed);
anything else is English. Without `lang` the `language` setting is used (`system` = English).
The `/api/cook` text has Korean and English labels; `ja` / `zh-CN` get English labels around
translated advisor sentences.

---

## Meta and settings

### `GET /api/health`
`{ ok: true, app: "seeagents", version, commit, port }`

### `GET /api/meta`
```json
{ "version": "0.1.0", "commit": "abc1234", "platform": "windows",
  "locale": "ko-KR", "dataDir": "C:\\Users\\me\\AppData\\Roaming\\seeagents",
  "port": 4747, "languages": ["ko", "en", "ja", "zh-CN"] }
```
`platform` is `windows` | `macos` | `linux`; `locale` is the OS UI locale (BCP 47, `en` if unknown).

### `GET /api/settings`
The full `Settings` object with defaults filled in. Defaults:

```json
{
  "language": "system", "theme": "system", "launchAtLogin": false,
  "defaultView": "split", "trayIcon": "faceAndPercent", "clock": "24h",
  "providers": { "codex": true, "claude": true, "antigravity": true },
  "credentialVault": true,
  "sessions": {
    "extraClaudeRoots": [], "extraCodexRoots": [], "claudePath": null, "codexPath": null,
    "staleMinutes": 30, "doneHideMinutes": 30, "boardHours": 24,
    "processProbe": true, "restoreLayout": true
  },
  "layout": { "view": "split", "panes": [], "focus": 0, "sidebarOpen": true },
  "notifications": {
    "needsInput": true, "failed": true, "done": false, "limitLow": true, "bankedExpiry": true,
    "quietHours": { "enabled": false, "start": "22:00", "end": "08:00" }
  },
  "refresh": { "quota": "adaptive" },
  "privacy": { "mask": false, "redactSecrets": true, "telemetry": false },
  "updates": { "auto": true, "channel": "stable" }
}
```

### `PATCH /api/settings`
Body: a partial `Settings` object. Returns the full object after the change.

- Deep merge: objects merge key by key; arrays and scalars replace; `null` resets a key to its default.
- All or nothing: if any value is invalid nothing is saved.
- Unknown top-level keys are stored and returned untouched; unknown keys inside a known group are ignored.
- `400 { "error": "invalid_settings", "field": "sessions.staleMinutes", "code": "out_of_range", "message": "…" }`
  (`code`: `wrong_type` `not_allowed` `out_of_range` `invalid_path` `invalid_time` `invalid_id` `too_many` `invalid`).
  A body that is not a JSON object: `400 { "error": "invalid_json" }` or `invalid_settings` with `field: ""`.

| Field | Allowed | Effect in the backend |
|---|---|---|
| `language` | `system` `ko` `en` `ja` `zh-CN` | default `lang` of advisor text |
| `theme`, `defaultView`, `trayIcon`, `clock`, `layout.*`, `privacy.mask`, `sessions.restoreLayout`, `updates.channel` | see defaults; `layout.panes` ≤ 4 `{provider,id}`, `layout.focus` must point at a pane | stored for the UI / shell |
| `launchAtLogin` | bool | applied on macOS (LaunchAgent); on Windows the desktop shell applies it |
| `providers.*` | bool | off = that provider's sessions are not scanned and its accounts are not refreshed or discovered |
| `credentialVault` | bool | off = discovery never reads the OS credential store |
| `sessions.extraClaudeRoots` / `extraCodexRoots` | ≤ 16 absolute paths (or `~/…`) | scanned in addition to `~/.claude/projects` / `~/.codex/sessions`; the folder itself or its parent is accepted |
| `sessions.claudePath` / `codexPath` | absolute path or `null` | CLI used for send / new session; a path that no longer exists falls back to auto-discovery |
| `sessions.staleMinutes` | 1–1440 | quiet longer than this with no owning process = `stopped` |
| `sessions.doneHideMinutes` | 0–10080 | finished sessions leave `/api/board` after this (`?all=1` still lists them) |
| `sessions.boardHours` | 1–720 | older sessions are not listed at all |
| `sessions.processProbe` | bool | off = no process table scan: `writer` is `unknown`, nothing is `stopped`, and "needs" falls back to Codex approval events only |
| `notifications.bankedExpiry`, `quietHours` | `HH:MM` local | gates the OS quota notifications; `needsInput` / `failed` / `done` / `limitLow` are stored for the shell |
| `refresh.quota` | `"adaptive"` or `60` `120` `300` `900` `1800` (seconds) | background quota refresh interval; adaptive = 3 min while the API is in use, 15 min otherwise |
| `privacy.redactSecrets` | bool | off = transcripts are shown unmasked (control sequences are still stripped) |
| `privacy.telemetry` | must be `false` | there is no telemetry |
| `updates.auto` | bool | background update check and auto-install preference |

---

## Workspace: board, subagents, focus

### `GET /api/board[?all=1]`
Sessions of Claude Code and Codex from the last `boardHours`, grouped by status. `all=1` also
returns finished sessions older than `doneHideMinutes`.

Served stale-while-revalidate: a board younger than 0.8 s is returned as is; an older one is
returned immediately while one background rebuild refreshes it (a rebuild can take seconds on a
large log history). Only the very first request after start waits for a build, and the desktop
app warms it at startup. Any settings change drops the cached boards.

```
BoardSnapshot {
  generated_at, counts: { running, needs, failed, stopped, done },
  total_sessions, total_subagents, hidden_done, tokens_are_estimates: true,
  writer_detection: { claude_reliable, codex_reliable, claude_pid_registry, note },
  groups: { running: [BoardSession], needs: [...], failed: [...], stopped: [...], done: [...] }
}
BoardSession {
  id, provider: "claude" | "codex", title, project, cwd, model, effort,
  status, writer, reported_status,          // reported_status: Claude Code's own "busy" | "idle" | …, or null
  needs: null | { source, kind, tool, command },   // only when status = "needs"
  doing,                                    // last card line
  events: [ { text, kind, file } ],          // newest 6 card lines
  started_at, updated_at, age_seconds, elapsed_seconds, tool_calls,
  tokens, own_tokens,                       // TokenUsage; tokens includes subagents, de-duplicated
  subagents: [SubagentSummary], subagent_counts, orphan_subagent
}
SubagentSummary {
  agent_id, agent_type, description, status, finished, depth, parent_agent_id, model,
  started_at, updated_at, elapsed_seconds, tool_calls, tokens, now_doing
}
TokenUsage { input, output, cache_creation, cache_read, total, requests, estimated }
```

Card lines: `file` lines carry the edited path in `text` (no prefix); `command` lines start with
`$ `; `add` / `remove` lines start with `+` / `-`; `tool` lines carry a tool name. Groups are
sorted newest first.

**When is a session `needs`?** (`needs.source` tells which rule fired)

1. `registry`: Claude Code's pid registry (`~/.claude/sessions/<pid>.json`) has a live entry for
   the session. `busy` is always `running`. A status of `waiting` is `needs`. Any other value
   (`idle`) with a tool call outstanding and 3 quiet seconds is `needs`.
2. `approval_event`: Codex recorded an approval request (`exec_approval_request`,
   `apply_patch_approval_request`, `request_user_input`, …) that has no result yet, quiet for 3 s.
3. `heuristic`: no direct signal. The outstanding call must be a permission-gated kind
   (shell, edit, web, MCP; for Codex only when `approval_policy` is not `never`) or a question,
   the owning process must be alive, and the log quiet for 20 s (3 s for a question). A slow
   shell command can look the same, so treat this source as "probably".
4. `owned`: a session SeeAgents runs itself waits on an approval or question listed in
   `GET /api/approvals` with `source: "owned"` (Claude `can_use_tool` control requests, Codex
   app-server approval / `requestUserInput` requests). It overrides the rules above, and the
   pane answers it in place (`POST /api/approvals/{id}`; also in the live feed's `approvals`).

`needs.tool` / `needs.command` are the tool and its command line or path (redacted), for the
"Waiting for your input" card.

Other status rules: registry `idle` + a final answer is `done` immediately; otherwise a write in
the last 180 s is `running`; a final answer is `done`; a runtime error as the last record is
`failed`; quiet longer than `staleMinutes` with no owning process is `stopped`. When the process
table can not prove absence (`writer: "unknown"`) a session is never `stopped`.

### `GET /api/sessions/{provider}/{id}/subagents/{agent_id}`
Newest 400 events of one subagent transcript, redacted. `provider`: `claude` | `codex`.
`404 { "error": "subagent not found" }`.

```
SubagentDetail {
  provider, session_id, agent_id, summary: SubagentSummary | null,
  events: [ { offset, index, kind, text, file, failed, timestamp, tool, truncated } ],
  has_older
}
```
`offset:index` is a stable key. `kind: "tool"` is a tool run whose arguments are not shown
(`text` = tool name). `tool` names the tool behind a `command` / `diff` / `tool` event (use it to
spot `Task` / `Agent` delegations). `truncated: true` means `text` was cut at 65,536 characters.
For `diff`, `file` is the path (Claude edits) or empty with an `apply_patch` body in `text`.

### `GET /api/sessions/{provider}/{id}/live`
Server-Sent Events for a session SeeAgents runs itself (`managed: true`): the reply as it is
written, before the transcript file has it. Needs the token like every route (read it with
`fetch`, not `EventSource`); not offered to paired phones. The current snapshot comes at once,
then one per change (at most ~20 a second); a session that is not owned just stays empty.

```
data: { version, running, user: { text, at } | null, text, done, segment }
```
`text` is the reply message streaming now (Claude text block, Codex agent message, Antigravity
answer step); a new message bumps `segment` and starts `text` over. `done`: the turn ended and
`text` is its last message. `user`: the last message SeeAgents sent (`at` in Unix ms).

### `POST /api/sessions/focus`
Body `{ "provider": "claude" | "codex" | "antigravity", "id": "<session id>" }` →
`{ "ok": bool, "method": "window" | "flash" | "deeplink" | "app" | "none", "reason"?: string }`

- `window`: the owning terminal / IDE / app window was brought to the front. The owner is found
  through the pid registry or the session's working directory, then the nearest ancestor process
  with a visible window is activated (Windows); on macOS the `.app` that contains it is activated
  and `method` is `app`.
- `flash`: Windows refused to hand over focus; the window's taskbar button flashes instead.
- `deeplink`: the session is hosted by the desktop app, or nothing is running it: opened through
  `claude://…` / `codex://threads/…`.
- `app`: only the app could be activated (Antigravity has no per-conversation link).
- `ok: false`, `reason`: `session_not_found` | `window_not_found` | `unsupported`.
  A session that a terminal process is running is never deep-linked into the desktop app when its
  window can not be found: that would fork the conversation.
- `400`: `invalid_request` | `invalid_provider` | `invalid_id`.

---

## Sessions (legacy list and actions)

| Route | Request | Response |
|---|---|---|
| `GET /api/sessions?limit=40` | `limit` 1–100 | `[SessionSummary]` across Codex, Claude, Antigravity (enabled providers only), newest first |
| `GET /api/sessions/{provider}/{id}` | | `SessionDetail { summary, messages: [{ role, text, timestamp, model }], active_run, last_run_error }`; `400` invalid provider, `404` not found |
| `POST /api/sessions/open` | `{ provider, prompt?, app_override?, resume_id?, cwd?, auto_paste?, auto_send? }` | `{ ok, app_opened, deep_linked, copied_prompt, auto_pasted, auto_sent, paste_hint }` |
| `POST /api/sessions/send` | `{ provider, session_id, resume_id?, cwd?, prompt, auto_send? }` | `{ ok, mode: "native_cli" \| "native_app", target, auto_sent, hint }` |
| `POST /api/sessions/stop` | `{ provider, session_id }` | `{ ok, stopped }` |
| `POST /api/sessions/new` | `{ provider, cwd?, prompt }` | `{ ok, provider, cwd, hint }` |

`SessionSummary { id, resume_id, provider, provider_name, title, project, cwd, last_user_message,
last_assistant_message, updated_at, status: "active" | "recent" | "idle", message_count, model, native_app }`.
In these routes `provider` in JSON bodies is `codex` | `claude` | `antigravity`. Errors: `400 { error }`.

## Accounts and quota advisor

| Route | Request | Response |
|---|---|---|
| `GET /api/dashboard?lang=` | | `DashboardResponse` |
| `GET /api/cook?task=&full=1&lang=` | | plain text for agents (cook order / full status) |
| `POST /api/refresh?lang=` | | syncs every enabled account + news → `DashboardResponse` |
| `POST /api/discover?lang=` | `{ include_keychain?: bool, lang? }` (no body = keychain allowed) | `{ added, updated, dashboard }` |
| `POST /api/accounts` | `{ provider, label, email?, plan?, native_app_note?, task_tags?, billing?, session_remaining?, session_resets_at?, weekly_remaining?, weekly_resets_at?, manual_banked_resets? }` | `201 { id }` |
| `PATCH /api/accounts/{id}` | any of `label, plan, native_app_note, task_tags, enabled, billing, manual_banked_resets, session_remaining, session_resets_at, weekly_remaining, weekly_resets_at` | `200`, `404` |
| `DELETE /api/accounts/{id}` | | `200`, `404` |
| `POST /api/accounts/{id}/refresh?lang=` | | `DashboardResponse`, `404` |
| `POST /api/news/refresh` | | `NewsSnapshot` |
| `POST /api/promos` | `{ provider?, title, description, event_type, expires_at?, url? }` | `201 PromoEvent` |
| `DELETE /api/promos/{id}` | | `200`, `404` |
| `PATCH /api/notifications` | `{ enabled, banked_expiry_24h, renewal_d3, codex_reset_signal, session_recovery }` | the saved object |
| `POST /api/notifications/test` | | `{ ok: true }` |

```
DashboardResponse { generated_at, summary, recommendations: [BurnRecommendation], timeline: [TimelineEvent],
                    accounts: [PublicAccount], news: NewsSnapshot, promo_events, notifications }
BurnRecommendation { rank, account_id, provider, provider_name, label, email, tier_label, native_app_note, task_tags,
                     score, urgency: "critical"|"high"|"medium"|"low", headline, action_tip, reasons,
                     session_remaining, weekly_remaining, remaining_weekly_tokens, total_available_tokens,
                     remaining_weekly_value_usd, total_available_value_usd, banked_count,
                     earliest_banked_expiry_hours, renewal_days_left }
PublicAccount { id, provider, provider_name, source: "local_auto"|"o_auth"|"manual", label, email, plan, native_app_note,
                task_tags, billing, next_renewal_iso, renewal_days_left, banked_resets, earliest_banked_expiry_hours,
                windows: [{ id, label, remaining_percent, used_percent, window_seconds, resets_at, extra_note }],
                extra_credits_balance, token_estimate, last_synced_at, last_error, has_credentials, enabled,
                burn_score, burn_reasons }
TimelineEvent { id, kind: "banked_expiry"|"weekly_reset"|"renewal"|"promo_expiry", at, days_from_now,
                provider, account_id, account_label, title, detail, urgent }
```
Credentials never appear in any response (`has_credentials` only). `last_error` is an English
message from the last sync.

## OAuth (adding accounts)

| Route | Request | Response |
|---|---|---|
| `POST /api/oauth/start` | `{ provider, label? }` | `OAuthSessionView { id, provider, workflow: "browser_callback"\|"manual_code", auth_url, status, account_id, error }`; `400 { error }` |
| `GET /api/oauth/sessions/{id}` | | `OAuthSessionView`, `404` |
| `POST /api/oauth/sessions/{id}/code` | `{ code }` | `{ account_id, label }`; `400 { error }` |
| `POST /api/oauth/sessions/{id}/open` | `{ browser: "firefox"\|"chrome"\|"default" }` | `{ ok: true }`; `404 { error: "oauth_session_not_found" }`; `500 { error: "browser_open_failed", message }` |
| `GET /api/oauth/google/callback?code=&state=` | browser redirect | an HTML result page (all text is HTML-escaped) |

The Google redirect URI follows the bound port (`http://127.0.0.1:<port>/api/oauth/google/callback`).

## Setup and updates

| Route | Request | Response |
|---|---|---|
| `GET /api/setup/status` | | `{ is_macos, accessibility_granted, accounts_count, cli_installed, cli_path, skills_installed, notifications_enabled, launch_at_login, ready_count, total_steps }` |
| `POST /api/setup/open-settings` | `{ pane: "accessibility"\|"notifications" }` | `{ ok }` (macOS) |
| `POST /api/setup/install-cli` | | `{ ok, cli_path, skills_installed, status }` |
| `POST /api/setup/autostart` | `{ enabled }` | `{ ok, launch_at_login, status }` |
| `POST /api/setup/app-ax` | `{ trusted }` | `{ ok, trusted }` |
| `POST /api/app/quit` | | `{ ok }`: asks the desktop shell to quit; `ok: false` (and nothing happens) when the server runs without a shell |
| `GET /api/update/status` | | `UpdateStatus` |
| `GET /api/update/check?force=1` | | `UpdateStatus` |
| `POST /api/update/apply` | | `UpdateStatus`; `400 { error }` |
| `PATCH /api/update/prefs` | `{ auto_check?, auto_install_releases? }` | `UpdateStatus` |

---

## Embedding (desktop shell)

```rust
let server = seeagents::run(seeagents::ServerOptions {
    static_dir: Some(resource_dir.join("web")),   // built UI
    data_dir: None,                                // default: <OS config dir>/seeagents
    ..Default::default()                           // 127.0.0.1:4747, fallback to a free port
}).await?;
window.load(server.url());                         // http://127.0.0.1:<chosen port>
// on quit:
server.shutdown().await;                           // graceful, removes server.json
```

`ServerOptions { bind, port, port_fallback, static_dir, data_dir, background_tasks, log_to_file, log_to_stdout }`.
`ServerHandle::{ port(), addr(), url(), data_dir(), shutdown().await, wait().await }`.
Errors: `ServerError::NotLoopback(ip)` | `ServerError::Bind { port, source }`.

The shell also uses `seeagents::desktop`: `attach_shell()` (the shell owns launch-at-login; the backend stops
writing its own login item and `POST /api/setup/autostart` becomes a no-op), `board().await` (ids, status and
folder name per session, from the same cache as `GET /api/board`), `open_panes()`, `language()` and
`quit_requested().await` (resolves on `POST /api/app/quit`).

CLI equivalents: `seeagents [--port N] [--no-port-fallback] [--static-dir DIR] [--data-dir DIR] [--no-background]`;
environment: `SEEAGENTS_PORT`, `SEEAGENTS_DATA_DIR`, `RUST_LOG`.

## Phone access (preview, off by default)
Design and threat model: `docs/MOBILE.md`. Management routes on this (loopback) API:

| Route | Returns |
| --- | --- |
| `GET /api/remote` | `{ enabled, address, offer_expires_at, devices: [{ id, name, paired_at, last_seen }], max_devices }` |
| `POST /api/remote/pair` | starts the LAN listener if needed, returns `{ url, qr_svg, address, expires_at }`; `503 no_lan_address` / `lan_bind_failed` |
| `DELETE /api/remote/devices/{id}` | status, `404 device_not_found` |
| `POST /api/remote/disable` | status (listener stopped, every phone forgotten) |

The phone talks to a **separate listener** on the private LAN address (port 4748 or a free one) that only
serves `GET /m`, `POST /m/api/pair { code, name }` → `{ device_id, token }` and
`GET /m/api/board` (`Authorization: Bearer <token>`, a reduced board). It accepts private, link-local and
loopback peers only and `Host: <advertised ip:port>` only; writes need `X-SeeAgents: 1`.

## Data directory and logs

`<data dir>` is `SEEAGENTS_DATA_DIR`, else `%APPDATA%\seeagents` (Windows) or
`~/Library/Application Support/seeagents` (macOS).

| File | Content |
|---|---|
| `store.json` | accounts (with credentials), promos, notification switches, settings. Never read it from tools. A file that can not be parsed is copied to `store.json.corrupt-<time>` before a fresh one is started. |
| `server.json` | port and pid of the running server |
| `logs/seeagents.log` | JSON lines, rotated at 2 MiB, 5 old files kept (`.1` … `.5`) |

Logs hold counts, durations, ports, setting names and error kinds only. Transcript text, prompts,
commands, tokens and emails are never logged; as a second check every line passes the redaction
rules before it is written (a line the rules would change is masked or withheld).

## Redaction

Everything read from a transcript is masked before it leaves the backend (unless
`privacy.redactSecrets` is off). Masked values become `[REDACTED]`:

- known token prefixes (`sk-…`, `ghp_…`, `github_pat_…`, `xox?-…`, `AKIA…`, `AIza…`, `glpat-…`, …), JWTs, PEM blocks
- `key=value` / `key: value` / `--key value` where the key ends in `api_key`, `token`, `secret`,
  `password`, `passwd`, `pwd`, `private_key`, `access_key`, `credentials` (Korean `비밀번호`, `암호` too)
  and the value is not a placeholder (`$VAR`, `<your-key>`, `true`, …) or a code expression
- `Authorization: Bearer|Basic …`, `Cookie:` headers, passwords inside URLs (`scheme://user:[REDACTED]@host`)
- strings of 32+ characters that mix upper case, lower case and digits with high entropy
- email addresses and phone numbers

Ordinary prose ("token count", "the password field"), dates, IP addresses, commit hashes, UUIDs
and `git@host:repo` remotes are left alone.
