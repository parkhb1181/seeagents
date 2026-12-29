# SeeAgents local API

The web UI and desktop shell use a loopback HTTP server. The board reads local agent
history and quota refresh calls each provider's usage endpoints. On macOS and Linux,
moving a session to Trash moves its local transcript. Paired
phones can retrieve session content. If you enable external notifications, ntfy or
your webhook receives the project name and a session title or a short summary of
a permission request or question. Webhooks also include the session ID and time.

- Base URL: `http://127.0.0.1:<port>`, API under `/api`. Everything else serves the built web UI
  (unknown paths return `index.html` so the client router can take over).
- Port: **4747**. If it is taken at startup the server binds a free loopback port instead. The
  real port is in `GET /api/health`, `GET /api/meta` and `<data dir>/server.json`
  (`{ port, pid, version, started_at }`, removed on shutdown).
- Most routes exchange UTF-8 JSON and use RFC 3339 timestamps. `GET /api/cook` normally returns
  plain text, the OAuth callback returns HTML, live feeds use SSE and the terminal uses
  WebSocket frames. Some successful writes return an empty body. Live `user.at` and
  `compacted.at`, for example, are Unix milliseconds.
- Field naming: the older routes use `snake_case`; `settings` and `meta` use `camelCase`
  (as specified in `docs/DESIGN.md` §6).

## Security

Enforced for every request, pages and static files included (`src/security.rs`):

| Rule | Detail | On failure |
|---|---|---|
| Loopback only | The server binds `127.0.0.1`. A non-loopback bind address is refused at startup. | no listener |
| Host allow-list | `Host` must be exactly `127.0.0.1:<port>` or `localhost:<port>` (DNS-rebinding defence). | `403 { "error": "forbidden_host" }` |
| Client header on writes | Every method except `GET` / `HEAD` must send **`X-SeeAgents: 1`** (blocks cross-site form posts). | `403 { "error": "missing_client_header" }` |
| Per-user token | API reads and writes require `Authorization: Bearer <token>` from `<data dir>/api-token` (0600 on Unix). Four paths have their own rules, listed below. | `401 { "error": "unauthorized" }` |
| No CORS | No `Access-Control-*` header is ever sent; preflight (`OPTIONS`) requests get `403`. The UI must be loaded from this same origin. | |

`GET /api/health` is public. `GET /api/oauth/google/callback` uses OAuth state.
`POST /api/auth/exchange` takes a browser ticket. `GET /api/terminal/ws` takes a
separate terminal ticket issued for a session or folder terminal. Both ticket types are single use.

A local guard rejection returns HTTP 401 with `X-SeeAgents-Auth: rejected`. This request did not reach its handler. The UI can retry with a newly issued credential. Provider errors and lost acknowledgements do not carry this marker. Desktop windows can sign in again through the shell. Browser tabs pick up a new one-time ticket when the user runs `seeagents open`.

| Browser sign-in route | Request | Response |
| --- | --- | --- |
| `POST /api/auth/ticket` | Bearer token and write header | `{ ticket, expires_in: 60 }` |
| `POST /api/auth/exchange` | `{ ticket }` and write header | `{ token }` or `401 bad_ticket` if used, expired or unknown |

The desktop shell signs its own window in with `?token=…`. The standalone
`seeagents open` opens `/?ticket=…` when it can mint a ticket. The web UI removes
the credential from the URL and keeps it in memory and the window's `sessionStorage`.
A shared copy in the origin's `localStorage` lets other tabs use a fresh sign-in.

Responses that pass the guard also carry `X-Frame-Options: DENY`, `Content-Security-Policy: frame-ancestors 'none'`,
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
| session / subagent `status` | `running` `needs` `failed` `stopped` `unknown` `done` |
| `writer` | `alive` `absent` `unknown` |
| card line `events[].kind` (board) | `message` `command` `result` `file` `add` `remove` `tool` |
| transcript `events[].kind` (subagent detail) | `user` `assistant` `command` `result` `diff` `tool` |
| transcript `events[].web.kind` (optional web tool metadata) | `search` `fetch` |
| transcript `events[].web.status` | `running` `done` `failed` |
| `needs.source` | `registry` `approval_event` `question_event` `owned` |
| `needs.kind` | `permission` `question` `unknown` |
| redaction marker inside any text | the literal `[REDACTED]` (render as a "hidden" chip) |

Web tool events carry the redacted search query or page URL in `text` (possibly
empty until the call progresses). Lifecycle updates share `tool_use_id`; the
optional `web.part` ordinal separates actions inside the same tool wrapper call.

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
  "port": 4747, "installed": ["claude", "codex"], "recoveryRenewed": null, "languages": ["ko", "en", "ja", "zh-CN"] }
```
`installed` lists the agents whose command was found on this computer.
`recoveryRenewed` is when a damaged `chat-recovery.sqlite3` was last replaced (Unix milliseconds), or `null`.
`platform` is `windows` | `macos` | `linux`; `locale` is the OS UI locale (BCP 47, `en` if unknown).

### `GET /api/diagnostics/responsiveness`

Returns the latest 32 desktop responsiveness transitions retained across restarts. Each
entry contains a Unix millisecond timestamp `at` and three booleans, `native`,
`renderer`, and `backend`, indicating which probes had stopped responding for at
least 15 seconds. An empty array means no transitions have been recorded.

### `GET /api/settings`
The full `Settings` object with defaults filled in. Defaults:

```json
{
  "language": "system", "theme": "system", "launchAtLogin": false,
  "defaultView": "split", "sendKey": "enter", "trayIcon": "faceAndPercent", "clock": "24h",
  "providers": { "codex": true, "claude": true, "antigravity": true },
  "credentialVault": true, "autoDelegate": false, "phoneApprovals": false, "phoneSessions": [],
  "phoneNotify": { "needs": true, "approvals": true, "failed": true, "done": false, "whenActive": false, "quietHours": true, "mutedProjects": [] },
  "externalNotify": { "kind": "off", "url": "" },
  "labs": { "phone": null },
  "sessions": {
    "extraClaudeRoots": [], "extraCodexRoots": [], "claudePath": null, "codexPath": null,
    "staleMinutes": 30, "doneHideMinutes": 0, "boardHours": 720,
    "processProbe": true, "keepAwake": false, "restoreLayout": true, "ownedIdleMinutes": 60, "ownedMax": 8,
    "autoCompact": true, "compactIdleMinutes": 54, "compactMinTokens": 200000,
    "promptSuggestions": true
  },
  "layout": { "view": "split", "panes": [], "focus": 0, "sidebarOpen": true },
  "notifications": {
    "needsInput": true, "failed": true, "done": false, "limitLow": true, "limitLowLevels": [20, 10], "bankedExpiry": true,
    "renewal": true, "codexForecast": true, "resetCountdown": false, "quotaEvaporation": false,
    "quietHours": { "enabled": false, "start": "22:00", "end": "08:00" }
  },
  "refresh": { "quota": "adaptive" },
  "privacy": { "localSessionsOnly": false, "artifactsLocal": false, "mask": false, "redactSecrets": true, "resetNews": true, "telemetry": false },
  "updates": { "auto": true, "channel": "stable" },
  "prices": []
}
```

### `PATCH /api/settings`
Body: a partial `Settings` object. Returns the full object after the change. `notApplied` (an array of setting names, only when not empty) lists saved
settings that did not take effect; sending them again tries again.

- Deep merge: objects merge key by key; arrays and scalars replace; `null` resets a key to its default.
- All or nothing: if any value is invalid nothing is saved.
- Unknown top-level keys are stored and returned untouched; unknown keys inside a known group are ignored.
- `400 { "error": "invalid_settings", "field": "sessions.staleMinutes", "code": "out_of_range", "message": "…" }`
  (`code`: `wrong_type` `not_allowed` `out_of_range` `invalid_path` `invalid_time` `invalid_id` `too_many` `invalid_rows` `invalid_sizes` `invalid_heights` `invalid`).
  A body that is not a JSON object: `400 { "error": "invalid_json" }` or `invalid_settings` with `field: ""`.
- Open windows read the whole object again every 15 seconds and show it under their own unsaved changes. A paired phone does so while
  visible and keeps the preferences set on it. The tray also reads it when it is shown again, before it shows an email.

| Field | Allowed | Effect in the backend |
|---|---|---|
| `language` | `system` `ko` `en` `ja` `zh-CN` | default `lang` of advisor text, and the language of desktop notices |
| `theme`, `defaultView`, `trayIcon`, `clock`, `sessions.restoreLayout`, `updates.channel` | see defaults | stored for the UI / shell |
| `sendKey` | `enter` (default) `shiftEnter` `modEnter` | Desktop windows follow saved changes unless a local edit is pending. The shortcut also sends a nonempty first message from any field of the new-session dialog. IME composition never submits. `modEnter` uses Cmd+Enter on macOS and Ctrl+Enter elsewhere. Alt+Enter always inserts a newline. |
| `layout.view`, `panes`, `focus`, `sidebarOpen` | `split` or `single`, up to 16 session `{provider,id}` or terminal `{provider:"terminal",id,cwd}` panes, a zero-based index (0 if empty), boolean | saved pane layout |
| `layout.rows`, `sizes`, `heights` | arrays of positive integers, omitted when empty | `rows` gives the number of panes per column and sums to the pane count (default one per column). `sizes` has one width per column and `heights` one height per pane. Weights are 1–10000 and default to equal. |
| `launchAtLogin` | bool | under the desktop app, the app sets the OS login item (macOS and Windows) and, at its next start after it was moved, writes the new path (on macOS only from an Applications folder). An item turned off in Task Manager stays off until this setting is turned on again; a standalone server applies it on macOS only (LaunchAgent) |
| `providers.*` | bool | filters board providers. Discovery does not look for logins of a provider that is off. Bulk refresh skips disabled providers and accounts. Refresh by account ID answers `409 provider_disabled` for a provider that is off. |
| `credentialVault` | bool | When off, discovery and Claude profile checks skip the OS credential store. File-based logins still work. On macOS, a Claude profile with a matching saved email and no credentials file reports `credential_vault_disabled`. A session already bound to that email can resume in its original CLI home. New sessions and handoffs that require an unchecked profile return `400 credential_vault_disabled`. |
| `autoDelegate`, `phoneApprovals` | bool | manages the cross-agent delegation skill and the Claude Code phone approval hook, respectively |
| `privacy.resetNews` | bool | When off, SeeAgents does not ask codex-reset.com and Reddit for reset news. Local session mode turns these requests off as well. |
| `privacy.localSessionsOnly` | bool | When enabled, paired phones can access only sessions in `phoneSessions`. Turning it off keeps the list but allows the whole board. The phone reads this flag on its normal 15-second settings poll while visible. Only the desktop can change it. |
| `privacy.artifactsLocal` | bool | Claude processes and terminals started from now on do not publish artifacts (`CLAUDE_CODE_DISABLE_ARTIFACT=1`). `privacy.localSessionsOnly` implies it. |
| `phoneSessions` | Up to 50 keys of the form `claude:id`, `codex:id` or `antigravity:id`. IDs use 1–128 ASCII letters, digits, underscores or hyphens. | Send `{"phoneSessions":{"codex:abc":true}}` to share one session or `false` to stop sharing it. The server applies exactly one key under the settings lock. Repeating the same change has no effect. An array replaces the entire list. Desktop responses contain the array. Phone RPC omits it. Desktop windows follow changes on their settings poll. |
| `phoneNotify.*` | booleans, plus `mutedProjects` (folder names) | Selects push kinds, whether to push while active and whether to observe desktop quiet hours. The desktop rechecks sharing, kinds, muted projects, quiet hours and user activity (unless `whenActive` is on) before relay delivery. It sends immediately when a phone is free and spaces all subsequent pushes to that phone beyond the relay’s 10-second window, including across reconnects. Pending approvals go first, grouped into sealed envelopes of up to 3,000 bytes. Only approvals in a successfully written frame leave that phone’s retry queue. The three newest ordinary notices wait for a free slot and go out newest first. They keep their original time and expire after 15 minutes. The phone shows the first notice and a count of the others. Only a single eligible approval offers lock-screen actions. Open phone pages receive all notices for sessions they can see without waiting for a push slot. |
| `labs.phone` | bool or null | the phone connection, still being tested. `null`: never chosen, so off; an installation that already used it is set to `true` once at start. Turning it off ends phone access and keeps the paired phones |
| `externalNotify.kind`, `externalNotify.url` | `off`, `ntfy` or `webhook`, and a destination URL | forwards selected notices when configured. Not checked on save: a URL that is not `https` (or `http` to `localhost` / `127.0.0.1`) is stored but never sent to |
| `sessions.extraClaudeRoots` / `extraCodexRoots` | ≤ 16 absolute paths (or `~/…`) | scanned in addition to `~/.claude/projects` / `~/.codex/sessions`; the folder itself or its parent is accepted |
| `sessions.promptSuggestions` | Boolean (default true) | Ask Claude for a likely next message after each turn (`suggestion` in the live view). |
| `sessions.keepAwake` | Boolean (default false) | On macOS and Windows, prevent idle system sleep during active turns, including schedules and temporary chats. Standalone CLI and MCP delegations use the saved setting for the duration of each run. Idle sessions and turns blocked on input do not count. Nonblocking questions leave the hold active. An unnamed Antigravity stream releases the hold after 15 seconds without output. The display can sleep. No effect on Linux. |
| `sessions.autoContinueOtherAccount` | Boolean (default false) | Automatically continue managed Claude sessions stopped at a usage limit on another ready account. |
| `sessions.claudePath` / `codexPath` | absolute path or `null` | The CLI for everything that starts or looks for it: messages, new sessions, schedules, temporary chats, delegation, quota checks and the sign-in to a Claude account. Without it, or when the file no longer exists, SeeAgents looks in the usual install folders, then on its PATH, then where Node version managers keep commands (nvm: the version its `default` alias names, else the newest that has the command; fnm, Volta, asdf, mise, pnpm). It runs no shell for that. The folder of the CLI comes last on the PATH the CLI gets |
| `sessions.staleMinutes` | 1–1440 | quiet longer than this with no owning process = `stopped` |
| `sessions.doneHideMinutes` | 0–10080 | legacy client field. Completed sessions stay in the recent list for 30 days after their last activity. |
| `sessions.boardHours` | 1–720 | legacy client field. The recent list uses a fixed 30-day activity window. |
| `sessions.processProbe` | bool | disables process-table evidence when off. Recent writes can still mark a session running. Direct signals such as Codex approval events, pending owned approvals and Antigravity questions can still produce `needs`. |
| `sessions.ownedIdleMinutes`, `sessions.ownedMax` | 5–240 min, 1–32 processes | releases idle agent processes and caps how many SeeAgents runs |
| `sessions.autoCompact`, `sessions.compactIdleMinutes`, `sessions.compactMinTokens` | bool, 5–240 min, 100000–2000000 tokens | automatic compaction of supported owned sessions. With automatic compaction enabled, the idle threshold must be shorter than `ownedIdleMinutes`. |
| `notifications.bankedExpiry`, `renewal`, `codexForecast`, `resetCountdown`, `quotaEvaporation` | bool | Controls desktop notices for banked resets, a renewal within 3 days, a Codex reset forecast of 50% or more, limit resets and expiring quota. `resetCountdown` covers the countdown and a recovered 5-hour limit, which is left out when the countdown already announced that reset. The first three and the recovery also need their value of `PATCH /api/notifications`. |
| `notifications.limitLow`, `notifications.limitLowLevels` | bool, array of up to 4 integers (1–90) | alerts when remaining quota falls to a threshold; empty thresholds disable this alert |
| `prices` | array of up to 40 objects `{model,input,output,cacheWrite?,cacheRead?}` | USD per million tokens; longest model prefix wins. Optional cache rates default to input. |
| `notifications.quietHours` | `{enabled, start, end}` | `enabled` is boolean. Start and end are local times in `HH:MM` format. |
| `refresh.quota` | `"adaptive"` or `60` `120` `300` `900` `1800` (seconds) | background quota refresh interval; adaptive = 10 min while the API is in use, 15 min otherwise; an account that answers 429 is left alone for 15 min, doubling up to 2 h |
| `privacy.mask` | bool | hides identifying details in the UI and masks email addresses in Markdown exports and desktop notices |
| `privacy.redactSecrets` | bool | controls masking on board, transcript events and Markdown exports. See Redaction for the legacy list and detail exceptions. |
| `privacy.telemetry` | must be `false` | there is no telemetry |
| `updates.auto` | bool | toggles the desktop shell's background update check/download and stores the backend updater preferences |

---

## Workspace

- **Find a session or command.** Open the command palette from the sidebar, or press
  `⌘ Shift P` on macOS or `Ctrl Shift P` on Windows and Linux. With a session open,
  search for **Review Git changes** to show its diff.
- **Bookmark a message.** Select the bookmark beside a prompt or reply. Open
  **Conversation bookmarks** above the conversation to jump back or rename it.
- **Branch a conversation.** In a Claude session, `/fork` sends your next message
  in a new branch from the end of the conversation. To branch earlier, use the
  branch icon beside a completed reply in an idle Claude or Codex session.
  For Codex, choose the final reply of a completed turn.
  A queued `/fork` applies only to the first message behind it. Removing that message cancels the fork.
  Copying an unconfirmed fork into an empty composer restores the fork choice.
- **Rewind to a message.** Use the rewind icon beside your message. You can branch
  from just before it, restore files when a checkpoint is available, or select both.
  Check the preview for files marked **Remove**. To reverse a file restore, open
  **Undo file restore** above the conversation and select the saved state.
- **Work in a separate checkout.** Select **Start in a new Git worktree** when
  creating a session. Use the branch icon beside the project in the session list
  to manage its worktrees. Clearing a missing folder’s registration updates Git’s
  records. Deleting a selected worktree removes its checkout.
- **Choose a Claude account.** On the desktop, open a Claude account’s details in
  **Accounts**. Set up its CLI profile, sign in with the displayed command,
  then select **Check sign-in**. A ready, enabled account appears in the new session form.

### `GET /api/board[?all=1]`
Sessions from enabled Claude Code, Codex and Antigravity providers, grouped by status.
The recent list covers the last 30 days of activity for all statuses. Open panes, pinned sessions,
live registered sessions and manually archived sessions remain addressable beyond that window.
The UI separates the archive using `sessionMeta[provider:id].archived`. Restoring a session
explicitly makes it recent for 30 days. `all=1` is accepted for compatibility.

The server returns a cached board immediately and starts a background rebuild if the board
is at least 0.8 seconds old. A request waits for a build when its `all` setting has no cached
board yet. The desktop app warms the default board at startup. Settings changes invalidate
the cached boards.

A rebuild reads only logs that changed. What the board shows of the others (the title, prompt lines,
newest card lines, status and token counts, never whole transcripts) stays in memory for up to 20,000
files of each kind, about 16 KB a session, until the file is deleted or no longer listed. Changing
`privacy.redactSecrets` has every log read again.

The tray and the notices look at this board every two seconds. They have it rebuilt at each look
while a session runs or waits for the user, a turn SeeAgents runs is busy, an approval is pending
or the API was used in the last five seconds. Otherwise it is rebuilt every ten seconds, so a
session started in another app can be noticed up to that much later.

```
BoardSnapshot {
  generated_at, counts: { running, needs, failed, stopped, unknown, done },
  total_sessions, total_subagents, hidden_done, tokens_are_estimates: true,
  writer_detection: { claude_reliable, codex_reliable, claude_pid_registry, note },
  groups: { running: [BoardSession], needs: [...], failed: [...], stopped: [...], unknown: [...], done: [...] }
}
BoardSession {
  id, provider: "claude" | "codex" | "antigravity", title, project, cwd, model, effort,
  status, root_status, actively_running, writer, reported_status, // reported_status: Claude Code's own "busy" | "idle" | …, or null
  needs: null | { source, kind, tool, command },   // only when status = "needs"
  doing, researching,                       // last card line, whether a lookup is in progress
  events: [ { text, kind, file } ],          // newest 6 card lines
  started_at, updated_at,
  turn_at?: string,                         // when the person sent the newest message, once its turn finished or failed; a Codex `!` command is not a message
  age_seconds, elapsed_seconds, tool_calls,
  tokens, own_tokens,                       // TokenUsage; tokens includes subagents, de-duplicated
  context: null | { used, window },         // context tokens in the latest request
  subagents: [SubagentSummary], subagent_counts, orphan_subagent,
  managed,                                  // SeeAgents runs this session
  writer_app?: "terminal" | "desktop",      // detected external writer
  queue_unavailable?: true,                // external Codex queue blocked for this session
  limit?: { reset_at: string | null },      // session hit a usage limit
  unlisted?: true                           // phone RPC only: the work screen leaves it out of its list
}
SubagentSummary {
  agent_id, agent_type, description, status, actively_running, finished, depth, parent_agent_id, model,
  started_at, updated_at, elapsed_seconds, tool_calls, tokens, now_doing, researching
}
TokenUsage { input, output, cache_creation, cache_read, total, requests, estimated }
```

Card lines: `file` lines carry the edited path in `text` (no prefix); `command` lines start with
`$ `; `add` / `remove` lines start with `+` / `-`; `tool` lines carry a tool name. Groups are
sorted newest first.

A phone gets neither `sessionMeta` nor `sidebarFolders`. In its board, `unlisted` marks archived sessions,
sessions of hidden folders and the earlier parts of a conversation that was switched to another agent. They
stay in the answer, so a notice can still open them.

`root_status` describes the main agent. `status` also includes active children.
`actively_running` counts the main agent when its own turn runs. Explicit approvals and questions appear in `needs`.
The source is `registry` for a live waiting report, `approval_event` for a Codex request,
`question_event` for an outstanding question, and `owned` for a request in the app's approval list.

App-managed sessions use their provider's turn state. In external Claude and Codex sessions,
final answers are recognized immediately. Recent activity in unfinished records can indicate work
for up to 180 seconds. An ambiguous folder match leaves writer ownership unknown.
A quiet unfinished session without reliable activity evidence shows `unknown`. A confirmed
absent writer past `staleMinutes` shows `stopped`.
A live registered Claude session can appear before its transcript is available.

On a managed session, `writer_app` appears only when another live process identifies
the same session in Claude's PID registry or through an explicit `codex resume <uuid>`
or `codex exec resume <uuid>`. SeeAgents excludes its own descendants. A unique
working-directory match can identify a terminal only for an unmanaged session.
An interactive resume can switch threads, so its launch ID only informs the managed
session warning, even when `writer` is `unknown` or `absent`. Only `codex exec resume <uuid>`
identifies a Codex writer by launch ID.
Multi-session hosts such as Codex Desktop alone cannot identify a thread.

### History, search and workspace tools

| Route | Request | Result |
|---|---|---|
| `GET /api/history` | Optional exact `folder` key, `hide_agent_runs=true` to exclude non-interactive Codex runs, `past=true` (more than 30 days inactive, filtered before limiting), `q`, `provider` (`claude`, `codex` or `antigravity`), `limit` (default 60, range 1–200) | `{ items: [{ provider, id, title, cwd, folder, updated_at }], total }`. Matches every query word against title, folder, path, ID or provider across main sessions, whether accented letters and Hangul are stored composed or decomposed. Newest first, with the total before limiting. |
| `POST /api/history` | JSON with the same filters, an optional exact `folder` key, and `exclude` (array of folder keys). Keys are `project:<cwd>` or `unknown:<label>`. | Same history page. Folder filters apply before the result limit. |
| `GET /api/search` | `q` (at least two characters), optional `limit` (default 40, range 1–100), `refresh` (default true), filters `provider:claude|codex|antigravity`, `project:<folder>`, `date:today|yesterday|7d|YYYY-MM-DD|YYYY-MM` (date ranges use `A..B`). `project:` ignores case and whether letters are stored composed or decomposed | `{ hits: [{ provider, id, title, cwd, updated_at, role, snippet, matches, message? }], partial, more, indexing }`. Searches user and assistant messages (not the summary a switched conversation starts with) in main Claude/Codex/Antigravity transcripts via a local SQLite FTS5 index, skipping subagents and lines over 512 KiB. Each hit groups matches from one session. `message` is the key (`offset:index` of its event in `GET /api/sessions/{provider}/{id}/events`) of the matching message the snippet is from. A message that Codex recorded twice in a row has the key of its first record, the one the events list. `message` is absent when it is not known, and points nowhere when the transcript was rewritten since. With filters only, snippets are empty, matches are zero and there is no `message`. The newest sessions come first, and `more: true` says that more match than `limit` returns. Before the index is ready, the initial request scans Claude/Codex transcripts for up to four seconds. An unfinished scan sets `partial: true`. When `indexing: true`, a pass is due or running. Repeat with `refresh=false` to avoid starting another pass. With background jobs disabled, no update is requested. Pending polls return `{ hits: [], partial: true, indexing: true }`. Keep the initial results until `indexing` is false. Desktop only. |
| `GET /api/artifacts` | Optional `days` (default 14, range 1–90), `limit` (default 300, range 1–1000), `q` (part of a path or session title, case-insensitive, applied before the limit), `page=true` | Array of `{ path, name, action, exists, provider, session_id, session_title, cwd, at }` for files agents created, edited or deleted: each file once with its newest change, newest first. Files a subagent wrote are listed under the session that started it. With `page=true` the answer is `{ items, total, partial }`: `total` counts the matching files before the limit. Per request the 400 most recently changed Claude and Codex transcripts are read, and in addition up to 400 Claude subagent records and 400 Antigravity transcripts. An unchanged transcript is not read again. `partial: true` means that more changed in the period, so files may be missing. |
| `GET /api/extensions` | — | Array of installed skills and plugins with `{ agent, kind, name, description, path, enabled, ours }`. |
| `POST /api/files/open` | `{ path, reveal? }` | Opens an existing path listed by artifacts or extensions, or shows it in the file manager when `reveal: true`. Returns `{ ok: true }` or `400`. |
| `POST /api/pull-requests` | `{ urls }` with addresses of the form `https://<host>/<owner>/<repo>/pull/<n>` | What the user's GitHub CLI says about them, up to 50: `{ pull_requests: [{ url, title, state, additions, deletions }] }`, `state` being `open`, `draft`, `merged` or `closed`. An entry with only `url` could not be looked up. Other addresses are left out. |
| `POST /api/open-url` | `{ url }` | Opens an HTTP(S) address with a host (up to 2,048 bytes) in the default browser. Returns `{ ok: true }` or `400`. The desktop UI keeps up to 10 recently opened HTTPS pull request links in local storage only. |
| `POST /api/attachments` | `{ data }` with base64 image data or a base64 data URL | Saves a PNG, JPEG, GIF or WebP image (up to 10 MiB decoded) and returns its local `{ path }`. |
| `POST /api/attachments/file?name=<filename>` | Binary file body, up to 10 MiB | Saves a local attachment and returns its absolute `{ path }` on the desktop. |
| `GET /api/attachments/{name}/preview` | Server-issued image basename | Returns a JPEG thumbnail as a `{ data }` data URL, or 404 for unavailable attachments. |
| `GET /api/notices` | Optional `since`, default 0 | `{ notices: [{ seq, at, kind, key, project, title }], last }`. Use `last` as the next cursor. Sequence numbers are per server run. |
| `GET /api/usage` | Optional `days` (default 30, range 1–120) | Array of `{ day, provider, model, project, input, output, cache_write, cache_read, cost, price_source }` from local logs. `day` is a local date. `input` leaves out what `cache_read` and `cache_write` count, for Codex too. `cache_write` counts every cache write. `cost` is API-equivalent USD or null: Claude cache writes kept for an hour count at twice the input price and the others at 1.25 times, unless `prices` has the model, whose cache-write rate then covers all of them. `price_source` is `list`, `estimate`, `custom` or null. |
| `GET /api/ports` | — | Array of listening TCP ports with `{ port, pid, command, cwd, local_only }`. Ports can be opened to paired phones with [`/api/previews`](#dev-servers-on-a-phone). |
| `GET /api/owned` | — | Array of SeeAgents-managed sessions and processes with `{ provider, session_id, role, state, pid, cwd, started_at, last_used, last_error }`. `started_at` is Unix seconds or null. `last_used` is Unix milliseconds. |
| `GET /api/models` | — | `{ claude, codex, antigravity }` (Claude from the answer of `claude` to an `initialize` request, which names the version behind `opus` and the default; no model is asked, cached an hour, plain names without versions when it does not answer; Antigravity from `agy models`, cached 10 minutes; a slug ending in a level such as `gemini-4-neon-high` is listed as model `gemini-4-neon` with that effort, and joined again when sent). Each entry has `models`, `efforts`, `fast`, `default_model` and `default_effort`. Each model supplies its `id`, `label`, `efforts` and `fast` tiers. |
| `GET /api/commands` | Optional `provider` (`claude`, `codex`, `antigravity`), project `cwd`, and `session_id` for runtime commands | Array of composer slash commands with `{ name, description, kind, scope, insert }`. |
| `POST /api/pick-folder` | — | Opens the macOS folder picker. Returns `{ path }` with a string or null on cancellation, or `501 no_picker` when unavailable. |
| `POST /api/app/window` | `{ session: "claude:<id>" }` or `{ session: "codex:<id>" }`, with optional numeric `x` and `y` | Requests a desktop window at the given position when both coordinates are supplied. Returns `{ ok }`, false without an attached shell. |

### Schedules

| Route | Request | Result |
|---|---|---|
| `GET /api/schedules` | — | Array of schedule views. |
| `GET /api/schedules/lost` | — | `{ lost }`: why some saved schedules are missing from the list, or `null`. |
| `POST /api/schedules` | Schedule input | Creates a schedule and returns its view. `400 already_continued`: a limit continuation (below) of a session whose work went on in another one. |
| `PUT /api/schedules/{id}` | Full schedule input | Replaces editable fields and returns the updated view. A message still waiting behind a running turn is taken back; if the schedule is due, it starts again with the changes. `already_starting`: the message is being sent. `400 already_continued`: as for `POST`, when `enabled` is true; nothing is changed. |
| `DELETE /api/schedules/{id}` | — | Deletes the schedule and returns `{ ok: true }`. |
| `POST /api/schedules/{id}/enabled` | `{ enabled: true }` or `{ enabled: false }` | Returns the updated view. Turning it off also takes back a message still waiting behind a running turn. `already_starting`: the message is being sent, or it was turned on while one waits. `400 already_continued`: turning on is refused as for `POST`; the schedule stays as it was. |
| `POST /api/schedules/{id}/run` | — | Attempts a run immediately, even for a disabled schedule. Returns the updated view. Check `last_error` for launch failures. A new session keeps the schedule's model, effort and speed in `sessionMeta`. |

Schedule input requires `name`, `provider` (`claude`, `codex` or `antigravity`), an existing `cwd`, a
nonempty `prompt`, and `when`. Optional fields are `model`, `effort`, `fast` (speed tier), `enabled`
(default true) and `resume: { session_id }`. Resuming needs the
provider's CLI: a schedule never opens the app or uses the clipboard. A view adds `id`, `created_at`,
`last_run`, `last_error`, `failed_at` (after a failure), `runs` and `next_run`. An unknown ID returns
`404 not_found`.

A limit continuation is what the banner of a session stopped at a usage limit schedules: a `once`
schedule with `resume` and the banner's own prompt. A `model`, `effort` or `fast` it leaves out (or
`null`) is the one chosen for the session (`sessionMeta`) when it is sent; one it carries wins, and an
empty one is the default. Once the session was continued on another account
(`POST /api/sessions/handoff`, or by itself), it is not sent: it stays in the list, disabled, with
`last_error` `already_continued`, and cannot be enabled until the old session itself goes on with a
new message. `run` still sends it. Other schedules of the session are not touched.

While a run is starting or waiting for delivery, the view includes a `claimed_at` timestamp,
`next_run` is `null` and another run returns `already_starting`. Delivery, failure or withdrawal
clears the claim. On restart the server clears interrupted claims, records the unconfirmed start
in `last_error` and disables one-time schedules to avoid replaying them.

| `when.kind` | Other fields |
|---|---|
| `once` | `at` with an RFC 3339 timestamp |
| `daily` | `time` in local `HH:MM` |
| `weekly` | `time` and nonempty `days`, with Monday = 0 and Sunday = 6 |
| `interval` | `hours`, an integer from 1 to 168 |

### `GET /api/sessions/{provider}/{id}/events`

Omit `before` for the latest page of a main Claude, Codex or Antigravity transcript. The
response is `{ provider, session_id, events, has_older, next_before }`. Events within a page
are oldest first and use the event fields below. Pass the returned `next_before` as `before`
until it is null. `limit` defaults to 400 (range 1–400). A page can include extra events to
keep one source record together. For repeated reads of the same page, send its `ETag` in
`If-None-Match` to receive `304` when unchanged. `404 session_not_found` means that the session
certainly has no log: every session folder was read to the end without finding one. Otherwise the
answer is `404 session_unreachable`: a session folder is missing, empty or cannot be read (a drive
that is not connected, say), the log is in Codex's `archived_sessions`, the provider is off in
Settings, or it is an Antigravity conversation, for which the two cannot be told apart.

An event of kind `plan` changes the agent's step list. Its `plan` is one of `{ op: "set", steps }`,
`{ op: "add", step }`, `{ op: "update", id, text?, status? }` (`removed` for a deleted step),
`{ op: "advance" }` and `{ op: "mark", done, start? }` (places from 1). `plan_marks`, left out when
empty, holds the list as it stood above the page and the first prompt after it.
A `command` can have a `note`: what the agent says it does. A `user` event has `mid_turn: true` when Claude Code recorded it as sent during a turn.

### `GET /api/sessions/{provider}/{id}/image?path=…`

Desktop only. Pass a URL-encoded relative or absolute path. The server resolves it inside
the session’s recorded folder and returns `{ data }` with a JPEG thumbnail data URL
(up to 384 × 288). Only regular files up to 10 MiB that decode as PNG, JPEG, GIF or
WebP are eligible. The original file is never returned.

All refusals return an empty `404`, including unknown sessions, missing folders, the
home directory or filesystem root as the session folder, final symlinks, paths that
resolve outside the folder and invalid images.

### `GET /api/sessions/{provider}/{id}/export`

Downloads the recorded conversation oldest first. For the current end of a handoff chain,
the export follows completed links back up to 128 segments, labels each agent and model,
and flags missing earlier files or omitted history. Requesting an older ID exports only
that segment. Matching generated handoff prompts are omitted. A rewind or branch of such a segment has the
same earlier segments.
The authenticated local response uses `text/markdown; charset=utf-8`, an attachment filename
of the form `seeagents-<provider>-<id>.md` and `Cache-Control: no-store`. It includes session
metadata, messages, tool calls and results (which may be clipped). Question answers and
composer shell runs appear under the user. Web updates merge by call ID and action.
If the same call also ran a command, tool or edit, the export keeps its result.
Only SeeAgents attachment paths and composer attachment lines lose generated IDs.
Image uploads without an original name use `image.<ext>`. Unreadable portions are flagged
in the file. The same secret redaction as `/events` applies, with additional email masking
when `privacy.mask` is on.
Missing sessions return `404 session_not_found`. Unavailable over phone RPC.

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
The loopback SSE stream sends the reply from a managed session as it is written. Use
`fetch` with the Bearer header. The current snapshot arrives first, followed by updates
at up to five per second. Add `?snapshot=true` for one uncached JSON snapshot.
The desktop periodically checkpoints the latest provider reply per tracked chat in local encrypted storage, including when the pane is closed. Normal server shutdown flushes pending checkpoints. A forced exit can recover up to the last committed checkpoint.
After a restart, an unfinished reply has `running=false`, `done=true`, and
`end_reason="interrupted"`. Once the matching transcript record is visible, the desktop
sends `POST /api/sessions/{provider}/{id}/live/ack` with its `generation` and `version`.
A matching acknowledgment clears the saved reply body. An empty session with no saved
reply yields an empty snapshot.

```text
data: {"version":1,"running":true,"user":{"text":"Summarize the tests","at":1000},"text":"","done":false,"segment":1,"approvals":[],"compacting":false,"compacted":null}

```
`text` is the reply message streaming now (Claude text block, Codex agent message, Antigravity
answer step); a new message bumps `segment` and starts `text` over. `done`: the turn ended and
`text` is its last message. `user` is null until SeeAgents sends a message (`at` in Unix ms).
`compacting` is true while the conversation is summarised, also when Codex starts that on its
own. After compaction, `compacted` contains `at` in Unix ms, `auto` (true for automatic compaction)
and nullable token counts `before` and `after`, until the next message is sent. Live message
text can contain the original prompt and response.

`background_tasks` counts the background tasks (a build, a dev server) running in a Claude
session's process, also between turns; it is omitted when there are none. While there are any,
the process is not released for being idle or for `ownedMax`. Tasks Claude marks as `ambient`
do not count. Claude Code before 2.1.203 does not list its tasks: there each counts from its start
until its end is reported, and for four hours at most.

`plan` is the step list of the newest Codex turn: `[{ text, status }]` with `pending`, `running` or `done`.
While tools run, `running_tools` lists Codex MCP calls and Claude tool uses by
`item_id` (the transcript's `tool_use_id`) and `name`. A call can include the latest
Codex `message` (one line, up to 160 characters, subject to secret redaction) or
Claude's reported `elapsed_seconds` (whole seconds). Progress resets the quiet-turn
timer. Calls disappear on completion or turn end. The field is omitted when empty
and is never replayed from a saved reply.

### Approvals

| Route | Request | Result |
|---|---|---|
| `GET /api/approvals` | — | Pending `Approval` objects, oldest first. Owned requests also appear in their session's live snapshot. |
| `POST /api/approvals/request` | Claude permission hook payload with `provider?` (default `claude`), `session_id?`, `tool_name?`, `tool_input?`, `cwd?`. `force_wait?` skips the idle check for tests. | Loopback only. Returns `{ decision, answers }`. Normally waits up to ten minutes when phone approvals are on, a phone is paired and the Mac has been idle for at least two minutes. An ineligible request or timeout returns `{ "decision": "none", "answers": null }`. |
| `POST /api/approvals/{id}` | `{ decision, answers? }` | `{ ok: true }` on success. `404 not_found` for a missing, answered or incompatible request. |

An `Approval` has `id, source, provider, session_id, tool, detail, project, created_at` and
optional `questions`, `allow_always` and `truncated`. `truncated: true` means that `detail` is
not the whole request: the user can only `deny` it. Each question has `question`, `header`, `options` (each with `label`
and `description`), `multiSelect` and `other`. Use `allow` or `deny` for an owned request.
An owned non-question request with `allow_always: true` also accepts the explicit
`allow_always` decision (without answers), using the provider’s offered session approval.
A hook request also accepts `none` to let the original agent prompt the user.

For example, if a pending question has text `Which suite?` and option `Unit tests`, POST
the following JSON to the answer route using that approval's `id`. Include every question,
joining selected labels with a comma and space for a multi-select question.

```json
{"decision":"allow","answers":{"Which suite?":"Unit tests"}}
```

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
| `GET /api/chat-recovery/session/{provider}/{id}` | — | Pending message receipts. For a confirmed fork, either session returns the destination `key`, `resolved: true` and a null `cursor`. A provisional row without `resolved` cannot override a known destination. |
| `POST /api/sessions/send` | `{ provider, session_id, prompt, resume_id?, cwd?, model?, effort?, fast?, route?, fork?, join?, end_tasks?, auto_send? }` | `{ ok, mode, target, auto_sent, hint, session_id? }` |
| `POST /api/sessions/stop` | `{ provider, session_id }` | `{ ok, stopped }` |
| `POST /api/sessions/new` | `{ provider, prompt, cwd?, model?, effort?, fast?, worktree?, worktree_base?, permission?, account?, receipt? }` | `{ ok, provider, cwd, hint, session_id? }`. A nonempty `worktree` requests a new Git worktree and branch of that name, from `worktree_base` (default: the current checkout’s HEAD). The session starts in the folder of the worktree that matches `cwd`, or at its top when that folder was never committed. `permission` is a picks object as below. `receipt` (a UUID; version 7, whose time also tells requests from before a damaged receipt file was replaced) makes a repeated request return the session it already started; `409 start_pending` while that is still starting (repeat the same request), `409 start_unconfirmed` when nobody can say whether it started. |
| `GET /api/profiles` | — | Account profile views: `account_id, provider, state, dir, login_command, logout_command, login_email, uses_saved_login`. State is `unsupported\|none\|needs_login\|ready\|mismatch\|credential_vault_disabled`. `uses_saved_login` is true when the account is the one chosen in Account limits: a session on this profile then runs on the account's saved login instead of the profile's own. |
| `POST /api/profiles/{id}` | `{}` | Create a private CLI home, return its profile view and login command. The user signs in directly; no credential is copied. |
| `POST /api/sessions/handoff` | `{ provider, session_id, account? }` | `{ ok, session_id, account_id, account_label, cwd }`. Claude only. Source must be stopped at a limit; uses the source's recorded folder and redacted recent conversation. Optional account restricts recommendation candidates. Without it, an account chosen in Account limits is the only candidate; `no_ready_account` when that one is not tracked (`enabled` off), must be reconnected, is out of quota or hit the limit. Without `account`, the account on which this session stopped is never picked, and one on which an earlier session of its handoff chain stopped is left out until a successful check later than that stop measures at least 3% left in each of its limits, those of single models included (extra usage aside). An account named in `account` on which this session or an earlier one stopped needs such a check too, but only for the plan limits (5 hours, whole week). The new session runs with the model, effort and speed chosen for the source in the app, except a model whose own limit is used up on that account, and with the source's permission picks; without a mode among them it starts in `plan`. A limit continuation scheduled for the source is withdrawn (see Schedules). |
| `GET /api/sessions/{provider}/{id}/login` | — | The login the session's next turn runs on: `{ login: "default" }` (the CLI's own), `{ login: "profile", login_command }` (that of an account profile or sign-in folder, with the command that signs in to it), or, for the account chosen in Account limits, one of these two when its login is read from there, `{ login: "local" }` when it was read on this computer but is not there any more, and `{ login: "saved" }` when SeeAgents keeps the login itself (signing in to the same account with `POST /api/claude-login` renews it once it was refused). Never a token. Not for phones. |
| `GET /api/permission-modes` | — | `{ claude, codex, antigravity }`: each a list of axes `{ id, label, default, options: [{ id, label, description, level: safe\|caution\|danger }] }`. Claude: `mode` (manual, acceptEdits, plan, auto, dontAsk, bypassPermissions). Codex: `approval` (untrusted, on-request, auto-review, never) and `sandbox` (read-only, workspace-write, danger-full-access; `default` null = `config.toml`). Antigravity: `mode` (default, accept-edits, plan, auto, bypass = `--dangerously-skip-permissions`). |
| `GET /api/sessions/{provider}/{id}/permission-mode` | — | `{ picks }`: axis → option picked for the session (kept across restarts; empty = as the CLI runs without one). |
| `POST /api/sessions/{provider}/{id}/permission-mode` | `{ picks }` | `{ picks, applies: now\|next_turn }`. Claude switches a running process with `set_permission_mode` (bypass restarts it before the next message); Antigravity sets its ACP mode at once (skipping permissions restarts `agy acp` before the next message); Codex applies it on the next `turn/start`. Selecting Claude bypass or Antigravity bypass immediately allows this session’s pending tool requests in SeeAgents. Questions still wait for your answer. Codex `never` declines escalation instead of automatically allowing pending requests. Initial picks are recorded before the first prompt when the new session id is known, or as soon as the CLI reports the id. `400` for a mode the CLI does not offer. |
| `POST /api/sessions/trash` | `{ provider, id }` for Claude, Codex or Antigravity | Moves the local transcript to the system Trash, including a Claude subagent folder when present. For Antigravity this moves the session’s transcript exports from the app and CLI roots. Its native database and artifacts stay in place. Then deletes the session's checkpoints. When its folder is gone they are looked for in the repository its worktree was made beside, the one its folder was in and those of the other sessions on the board, each repository once and for five seconds at most: the session is moved in any case. The move goes on when the client disconnects, and a second request for the same session waits for the first. Returns `{ ok: true, moved, checkpoints_left }` with the number of moved entries; `checkpoints_left` is true when no repository was found in that time or Git refused, so that some may still be there. A session a conversation was switched to leaves its earlier part free again (see `GET /api/conversations`). |
| `GET /api/conversations` | — | `[{ from, to, title, marker, started_at, pending, source_id, branch? }]`: the switches between agents, with `from` and `to` as `{ provider, id }`. `title` is the title of the conversation. Everywhere a session has a title, the one `to` goes by is the name given in SeeAgents, else one the user gave in the CLI, else this `title`, else one the agent made up; Codex and Antigravity do not say whose a title is, so `title` comes before theirs. `marker` names the summary `to` starts with. An entry with `branch: true` leads from the same earlier part to a rewind or branch of the session it was switched to. A part that was moved to the Trash, or whose log is certainly gone, is left out: the part before it goes on with the one after it, or with a branch of it, or is a session of its own again. |
| `POST /api/sessions/shell` | `{ command, cwd? }` | Runs the command locally in the supplied directory (home by default) and waits up to 120 seconds. On Windows it runs in `cmd`, and output that is not UTF-8 is read in the console (OEM) code page. Returns `{ exit_code, stdout, stderr, truncated, timed_out, cwd }`. |
| `POST /api/sessions/{provider}/{id}/compact` | — | Requests compaction for a managed Claude or Codex session. Returns `{ ok: true }` or `409 not_compacted` if unavailable. |
| `GET /api/sessions/{provider}/{id}/checkpoints?cwd=…` | — | `{ repo, conversation, checkpoints: [{ n, kind, at, prompt_hash, partial, skipped }] }`; newest 50 per session. |
| `POST /api/sessions/{provider}/{id}/checkpoints/preview` | `{ n, cwd? }` | `{ tree, total, files: [{ path, change }] }`; `tree` identifies the current snapshot for confirmation. |
| `POST /api/sessions/{provider}/{id}/rewind` | `{ cwd?, checkpoint?, expected_tree?, conversation?: { offset, prompt, after?, model?, effort?, fast? } }` | Files require a matching preview tree; a stale preview is refused. Returns `{ restored: { undo, written, removed, failed } \| null, session_id, error }`. Conversation rewind branches rather than truncating the original. With `after: true`, offset is an assistant record; no file checkpoint is allowed. Claude branches at the message UUID, Codex at a completed turn boundary. The prompt starts the branch. |

`SessionSummary { id, resume_id, provider, provider_name, title, project, cwd, last_user_message,
last_assistant_message, updated_at, status: "active" | "recent" | "idle", message_count, model, native_app }`.
In these routes `provider` in JSON bodies is `codex` | `claude` | `antigravity`. Errors: `400 { error }`.

Attachments are removed seven days after they were saved. When the `[Attached file: <path>]` or
`[Attached image: <path>]` lines at the end of a prompt name one that is gone, `send` and `new`
send nothing and answer `400 { error: "attachment_missing", files: [{ name, index }] }`.
`index` counts the message's attachments from 1.

New session compares the text and attachments with the saved draft before creating
a worktree and again before sending `POST /api/sessions/new`. Where Web Locks are
available, the browser holds a per-draft lock from the first check through receipt
allocation, submission and draft cleanup. A waiting tab checks the draft after
acquiring the lock. Closing a tab releases its lock. Without Web Locks (for example,
on a phone over plain HTTP), the checks still run but simultaneous starts can race.

The legacy list's previews and detail's `messages[].text` can include original transcript
text even with `privacy.redactSecrets` enabled.

For `open`, `auto_paste` and `auto_send` default to true. Set `auto_send: false` to suppress
Return during automatic paste. **`send` ignores `auto_send`** and can immediately submit the
prompt. Use `resume_id` for a Claude or Codex native CLI continuation. With `route: "live"`
and `fork: false`, SeeAgents can queue to the live Codex thread or paste and submit to the
matching Claude window on macOS. Local session mode blocks live delivery. The board flags
the external Codex queue as unavailable in that mode, with a custom execution login or
while the session is open in SeeAgents’ native terminal. `fork: true` requests a separate session on supported paths.
`model`, `effort` and `fast` are optional strings for supported provider choices. One that is
left out stays as the running session has it. For Claude, an empty `model` or `effort` goes
back to the default. An empty `fast` means standard speed: a Codex session that Codex
reports as fast, or whose speed is unknown, is told so once.

When a Codex session opened with another sandbox is switched to workspace-write, the
network access and writable folders come from `sandbox_workspace_write` in the user's Codex
config for that folder. If Codex does not answer quickly, the turn gets neither.

A message sent while a Claude turn runs joins it only if that turn has the same model,
effort, speed and permissions. A model, effort or speed the request leaves out does not
count as different, and neither does a permission mode Claude can switch to at once.
Otherwise nothing is sent and the answer is
`400 { error: "turn_settings_differ", sent: false }`: send it again once the turn has ended.
`join: true` joins the turn with the settings it has. A permission mode that needs a new
Claude process is still refused while the turn runs. A Codex message for other settings waits
in SeeAgents and starts the next turn.

Between turns, a message that needs a new Claude process (other settings, or an expired login
for which there is a newer one) would end the background tasks running in the present one.
Nothing is sent then and the answer is
`400 { error: "background_tasks_running", sent: false }`: send it again once `background_tasks`
is gone from the live view, or with `end_tasks: true` to end them. `join: true` sends it to the
present process with the settings that has, unless its permissions or its login need a new one:
a permission mode that does is refused in the same way, and a new login ends the tasks.
Scheduled messages are sent with `join`.

When the session's folder is not there any more, nothing is sent and the answer is
`400 { error: "folder_missing; folder: <path>", sent: false }`.

When the CLI it needs is not found, the error of a send, a new session, a handoff, a rewind, a
goal, a native terminal, a schedule or a temporary chat is `cli_missing; cli: <name>`, with
`claude`, `codex` or `agy` as the name.

A failed `send` has `sent: false` when the message certainly did not reach the agent. The
same request, with the same `receipt`, may then be repeated. Without that field, a failure
from `send` itself can have come after the message was handed over.

The `send` result's `mode` is one of `owned`, `native_cli`, `native_cli_queued`, `native_app`,
`live_queued` or `live_pasted`. When the response includes a new `session_id`, use it for
subsequent messages. For example, a fork can return the following response.

```json
{"ok":true,"mode":"owned","target":"Claude","auto_sent":true,"hint":null,"session_id":"example-fork"}
```

### Changes and terminal in a session folder

These routes resolve the working directory from the session on the board. File and hunk checks include submodule changes even when hidden in the displayed diff. Discard does not recurse into submodules.

| Route | Request | Result |
|---|---|---|
| `GET /api/sessions/{provider}/{id}/diff` | Optional query `area`: `all` (default), `unstaged`, `staged` | `{ cwd, repo, branch, commit, diff, truncated, files, hidden }`. For a repository, `branch` is empty on detached HEAD and `commit` is the full HEAD ID or empty before the first commit. Diff against HEAD, work tree against index, or index against HEAD; untracked files included except in staged view. Each file state has root-relative `path`, `staged` and `unstaged` status letters, `untracked`, and `stamp`, an opaque value that changes when the file is saved. `hidden` counts changed paths left out because they look like a secret. `truncated` means that the diff or the list of new files was cut at 1 MiB; tracked files come first in both. A new file whose content is left out (not text, over 64 KiB, or after the first 20) does not set it: its part of the diff is `@@ -0,0 +0,0 @@ Content omitted (<reason>)`. |
| `GET /api/sessions/{provider}/{id}/git` | Optional query `local=true`: only `branch, ahead, behind`, without asking GitHub | `{ branch, ahead, behind, gh, pr }`. When present, `pr` contains `number, title, state, url, checks, new_commits`. `new_commits` is true when that pull request is merged or closed and the branch has commits that are neither in it nor on its base branch as last fetched: another one can be opened. A check contains `name, bucket, link, run_id`. |
| `GET /api/sessions/{provider}/{id}/git/failed-log` | Required query `run` (GitHub Actions run ID) | `{ log }` containing up to the last 150 lines from the failed run log. |
| `POST /api/sessions/{provider}/{id}/git/commit` | `{ message, staged_only?, branch?, commit? }` | Send both values from `/diff` or omit both (`branch_and_commit`). A changed branch or HEAD returns `push_changed` before staging. File edits alone are allowed. Runs hooks and returns `{ commit }`. By default commits all changes under the session folder and restores staging on failure (`still_staged` if restoration fails). Staged-only refuses staged paths outside the folder (`staged_outside`). The folder check and post-commit comparisons include submodule pointers even when Git hides them. After success, hook edits update only index entries still matching the staged snapshot. Working files are left alone by this update. |
| `POST /api/sessions/{provider}/{id}/git/files` | `{ action, paths, area?, shown?, stamps? }` | Stages, unstages or discards unstaged changes in the named current changed paths. Action: `stage\|unstage\|discard`. Returns `{ backups }` (Recovery paths for discarded content (OS Trash where available)). Git is asked about these paths alone, so they need not be in a cut `files` list; one that is not changed now is refused (`not_changed`) and nothing is done. `shown` is the part of `diff` that belongs to these files, from `diff --git` on and exactly as `/diff` returned it for `area` (`all` by default): when it is no longer the same, nothing is done (`file_changed`). Changes in other files do not matter. For files whose content `/diff` cuts or leaves out, send `stamps`, an object from path to the `stamp` that `/diff` listed: when one of these files was saved since, nothing is done either (`file_changed`). Without both, whatever is there now is acted on. A discard is refused with `session_busy` while the session works or is open in another process, such as a terminal. |
| `POST /api/sessions/{provider}/{id}/git/hunk` | `{ action, path, hunk }` | As above, for an exact current hunk from the staged (unstage) or unstaged (stage/discard) diff. Untracked files use whole-file operations. |
| `GET /api/sessions/{provider}/{id}/git/pr-comments` | — | PR review summaries, conversation comments, and inline comments from `gh`, with author, body, path/line where applicable, URL, timestamp and review state. |
| `GET /api/sessions/{provider}/{id}/git/push` | — | What a push of the current branch would do now, without sending anything: `{ branch, commit, remote, url, target }`. The remote is the branch’s push remote (`pushRemote`, `remote.pushDefault`, its upstream’s), else the only one, else `origin`; `url` has no password, and no user name except over SSH (it is part of where the push goes). |
| `POST /api/sessions/{provider}/{id}/git/push` | The object from `GET …/git/push` | Pushes that commit to that branch and sets the upstream the first time. Returns `{ ok: true }`, or the error `push_changed` when the branch, commit or remote is no longer the one given. Uncommitted changes stay where they are and are not sent. A refused push changes nothing and returns `<code>; git: <what Git and the server said>`: `push_behind` when the remote branch has commits that are not here, `push_refused` when the server refused it for any other reason, which its text gives, `push_hook` when the `pre-push` hook of this repository stopped it. The text keeps its line breaks and has no escape sequences; secrets in it are masked (`privacy.redactSecrets`) before it is cut to about 2,000 characters: the start and the end of what the server said, the end of what a hook printed. `…` on a line of its own marks a cut. Nothing is ever forced. |
| `POST /api/sessions/{provider}/{id}/git/pr` | `{ title, body?, branch?, commit? }` | Creates a GitHub pull request with `gh` and returns `{ url }`. With `branch` and `commit` (always both), only while they are current (`push_changed`). |
| `POST /api/sessions/{provider}/{id}/open-folder` | — | Desktop only: opens the session’s recorded directory in the system file manager. Returns `{ ok: true }` or `404 not_found` if the directory is missing. |
| `POST /api/sessions/{provider}/{id}/terminal` | — | Issues a single-use `{ ticket, term }`, valid for 30 seconds. Reopening a collapsed drawer uses this route. It reattaches to a running native CLI (`term` starts with `native-`) without starting one. Otherwise the drawer gets the session shell: the one still running, in the folder it was opened in even if the session has moved since, or a new one in the session folder. `404 not_found` if the session is unknown, or its folder is missing and no shell runs. Desktop only. |
| `POST /api/sessions/{provider}/{id}/native-terminal` | — | Explicitly starts or reattaches to the provider CLI and returns `{ ticket, term }`. The drawer uses this route for Open again after a CLI exits. An unsent command still requires a click. Desktop only. |
| `POST /api/terminal/ticket` | `{id,cwd}` | Issues `{ticket,term}` for a standalone terminal. ID must start with `term-`; cwd must be an existing absolute directory. |
| `DELETE /api/terminal/{id}` | — | Ends the shell or CLI named by `term` and cancels its pending tickets. Returns `{closed}`. |
| `GET /api/terminal/ws` | WebSocket upgrade with the issued ticket in the `ticket` query parameter | Starts or reattaches to the shell with that terminal ID; replays up to 256 KiB of recent output. The upgrade authenticates with its ticket. An expired or used ticket yields `401 bad_ticket`. |

On the terminal socket, send text frames such as `{"t":"in","d":"pwd\r"}` for input or
`{"t":"resize","cols":100,"rows":30}` to resize the terminal. Shell output arrives as
binary frames. Disconnecting the socket leaves the shell alive; closing the tab, ending
the shell, or shutting down the server ends it. A collapsed drawer reconnects through
the session’s `/terminal` route. Collapsing immediately returns an unsent queued
command to the queue for retry or removal. Only a direct command stays on offer
when the drawer reconnects. Up to 64 terminals run at once, hidden ones included. With 64
running, a socket that would start another closes with code `4001`, and `/native-terminal` returns
`409 cli_unavailable` with `too many terminals open` as its `message`. Code `4000` means the
page fell behind the output: attach again for the recent output. On macOS and Linux, a shell or
CLI gets `LANG=en_US.UTF-8` when `LC_ALL`, `LC_CTYPE` and `LANG` are all unset or empty.
Terminal routes are desktop/local only.

## Accounts and quota advisor

| Route | Request | Response |
|---|---|---|
| `GET /api/dashboard?lang=` | | `DashboardResponse` |
| `GET /api/cook?task=&full=1&lang=&json=1` | `task` filters the cook order. `full=1` selects full status for all accounts. JSON mode returns the dashboard (full), or the summary, up to 3 recommendations and matching public accounts (cook). | plain text or JSON |
| `POST /api/refresh?lang=` | | syncs enabled accounts of enabled providers and refreshes news → `DashboardResponse` |
| `POST /api/discover?lang=` | `{ include_keychain?: bool, lang? }`. No body allows vault access. In a JSON body, the flag defaults to false. Both honor `credentialVault`. | `{ added, updated, unsaved, known, skipped, dashboard }`; `unsaved` counts logins that were found but could not be saved, `known` those already in the list with nothing new. `skipped` lists logins that were found but not added: `[{ provider, reason: expired\|sign_in_again\|credential_store\|unreachable\|other, count }]`. `sign_in_again` means a Claude login made in SeeAgents that can no longer be used: sign in to that account again with `POST /api/claude-login`. It is not listed when the account was removed or already shows that it needs reconnecting. `credential_store` means the store refused or did not answer. |
| `POST /api/accounts` | `{ provider, label, email?, plan?, native_app_note?, task_tags?, billing?, session_remaining?, session_resets_at?, weekly_remaining?, weekly_resets_at?, manual_banked_resets? }` | `201 { id }` |
| `PATCH /api/accounts/{id}` | optional `label, plan, native_app_note, task_tags, enabled, billing, manual_banked_resets` and manual quota windows (below). `enabled: false` leaves the account out of recommendations, bulk refresh and automatic continuation; sessions still run on it when it is the one chosen in Account limits. | `200` empty body, `404` |
| `DELETE /api/accounts/{id}` | | `200` empty body, `404`. Also removes the same login found on this computer and the copies made for sessions. If sessions run on this account, they go back to the CLI’s own login first. `409 { error: "gpt_account", message }` leaves it in place: `quota_account_busy` or a sentence while its provider works, `quota_account_native_open` while a Codex terminal is open, `quota_account_unreadable` when it is not known which account sessions run on. |
| `POST /api/accounts/{id}/refresh?lang=` | | refresh by ID also syncs a disabled account → `DashboardResponse`; `404` for an unknown ID, `409 provider_disabled` when its provider is off |
| `POST /api/news/refresh` | | `NewsSnapshot` |
| `POST /api/promos` | `{ provider?, title, description, event_type, expires_at?, url? }` | `201 PromoEvent` |
| `DELETE /api/promos/{id}` | | `200`, `404` |
| `PATCH /api/notifications` | `{ enabled, banked_expiry_24h, renewal_d3, codex_reset_signal, session_recovery }` (booleans) | changes the fields sent and returns the whole saved object. All are `true` until changed. A notice also needs its switch in `notifications` of `/api/settings`: `bankedExpiry`, `renewal`, `codexForecast` and, for `session_recovery`, `resetCountdown`. |
| `POST /api/notifications/test` | | `{ ok: true }` |

For a manual quota window, send `session_remaining` with optional `session_resets_at`,
or `weekly_remaining` with optional `weekly_resets_at`. The server clamps the percentage
to 0–100. On account PATCH a timestamp sent alone is ignored, even when the response is 200.
To preserve existing quota notification switches when changing one, send all five values
from the dashboard's `notifications` object with the desired change.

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
                extra_credits_balance, window_paces: [WindowPace], token_estimate, last_synced_at, last_error, quota_eligible, needs_reconnect, has_credentials, enabled, provider_enabled,
                burn_score, burn_reasons }
WindowPace { window_id, label, kind, remaining_percent, window_seconds, started_at, resets_at,
             pct_per_hour, even_pct_per_hour, empty_at, status, basis, samples: [{at, remaining}] }
TimelineEvent { id, kind: "banked_expiry"|"weekly_reset"|"renewal"|"promo_expiry", at, days_from_now,
                provider, account_id, account_label, title, detail, urgent }
```
Account objects expose `has_credentials` and `last_error` (the last sync error). Provider
credentials stay in the account store. `last_synced_at` is the time of the last successful
quota reading, or `null` if unknown. A failed refresh keeps the previous reading and its time.

`quota_eligible` is the advisor's decision at `generated_at`. Only eligible accounts
contribute to quota totals and recommendations. Dates and money (banked resets, renewals,
monthly cost, the timeline) include every enabled account of an enabled provider.
`provider_enabled` is false while the provider is switched off in Settings: the account stays
in `accounts`, so that it can be managed, and counts nowhere else until the provider is
switched on again. Notifications, the tray, the CLI and MCP leave it out. Automatic delegation treats the
quota of accounts that are not eligible as unknown and prefers a measured login. Schedules run regardless.
Disabled accounts, rejected logins and unknown failures are excluded immediately. For
network failures, timeouts, HTTP 408, 429 and any 5xx, an enabled account stays eligible
only while its last successful reading is less than 3 hours old. Repeated failures never
extend that interval, and a temporary failure does not clear an earlier rejection of the
same login.

A login found on this computer can also be asleep: the Claude Code or Codex access token
expired while the app was not used, or the Antigravity app is not running. `last_error` is
then `Local login asleep. Open or run <app> once.` and the last reading stays eligible until
its weekly window resets (else the 5-hour or model window, or 3 hours without a reset time).
Once the token has expired, an earlier rejection still counts only if it was recorded
before the expiry.
`windows` keeps the values as last read. While `last_error` is set, the app shows a window
whose `resets_at` has passed as no data and leaves it out of rings and averages.
Eligibility alone does not guarantee a recommendation.
The full dashboard keeps excluded rows. Cook Order returns an empty recommendations
list when no account qualifies.

For refused OAuth logins, Codex can read usage with a matching local access token.
If that token is unavailable or rejected, SeeAgents can ask a temporary
`codex app-server` for `account/rateLimits/read`. The workspace and person in
`CODEX_HOME` must match before and after. The probe runs one at a time and times out
after 30 seconds. Its input is then closed, and it is killed only if it has not ended
3 seconds later. It respects 429 backoff and waits 30 minutes after a failed probe
for that account. The CLI owns its refresh token. Session logs are never a quota source.
Claude checks the local token's Anthropic profile UUID against the OAuth account
before reading usage, and looks in Keychain only while `credentialVault` is on.
Neither fallback replaces the saved OAuth login. `needs_reconnect` is then true: the quota
is current, but a run on the saved login cannot start. Only the account chosen in Account
limits runs on its saved login. While it is refused, automatic handoff answers
`no_ready_account`, and automatic delegation to Codex treats its quota as unknown. With no
account chosen, sessions on ready profiles are not affected; neither is delegation on the
CLI's own login (always so for Claude). A successful read or token refresh with its own
login, or a reconnect, clears the mark.

Overlapping refreshes and discovery keep the latest reading together with its timestamp.
A failure that started before that reading cannot set `last_error`, and a later failure
does not discard it. A Codex response with
credits alone updates the balance without confirming cached windows. An explicit
`rate_limit: null` with no other limits clears the windows, including on reconnect.
Window pace uses recent in-memory readings when
available, otherwise the average from the current window start through the last sync.
Null `empty_at` means no depletion is predicted before reset or no estimate is available.

## Claude sign-in through Claude Code

The app's "Add account → Claude" uses Claude Code's own `claude auth login`, not an
in-app OAuth flow. SeeAgents makes an empty CLI home under `<data dir>/profiles` and
reads the login the CLI saves there.

| Route | Request | Response |
|---|---|---|
| `POST /api/claude-login` | | `{ id, command, cli_found, opened }`: `opened` is true when a terminal running `command` was started; otherwise show `command` to run by hand. The command names the CLI by the path in `sessions.claudePath` when one is set |
| `GET /api/claude-login/{id}` | | `{ status: "waiting" }`, or `{ status: "completed", email, added }` once the login is saved and read (`added` is 0 for an account already in the list; one whose login SeeAgents kept itself and that was refused or has expired goes on with the new login, under the same ID and with its label, billing, notes and choice in Account limits), or `{ status: "by_hand", email }` when an account entered by hand already has this email: nothing was saved, so delete that account and start again. On macOS, `403 credential_vault_disabled` ends polling when the CLI has saved an email without a credentials file and `credentialVault` is off. Unknown IDs return `404`. |
| `DELETE /api/claude-login/{id}` | | `204` removes an unused folder. With Keychain access off on macOS, only an empty folder is removed. |

## OAuth (adding accounts)

| Route | Request | Response |
|---|---|---|
| `POST /api/oauth/start` | `{ provider, label? }` | `OAuthSessionView { id, provider, workflow: "browser_callback"\|"manual_code", auth_url, status, account_id, error }`; `400 { error }` |
| `GET /api/oauth/sessions/{id}` | | `OAuthSessionView`, `404` |
| `POST /api/oauth/sessions/{id}/code` | `{ code }` | `{ account_id, label }`; `400 { error }` |
| `POST /api/oauth/sessions/{id}/open` | `{ browser: "firefox"\|"chrome"\|"default" }` | `{ ok: true }`; `404 { error: "oauth_session_not_found" }`; `500 { error: "browser_open_failed", message }` |
| `GET /api/oauth/google/callback?code=&state=` | browser redirect | an HTML result page (all text is HTML-escaped) |

Poll the session for `status` (`waiting`, `completed`, `failed`) and `error`. The Google
redirect URI follows the bound port (`http://127.0.0.1:<port>/api/oauth/google/callback`).
Claude normally uses a one-off loopback callback. For `manual_code`, submit its
`code#state` locally in the `code` field. If Codex reports a bind failure for port 1455,
the same field accepts the complete browser callback URL, including the query string.
Keep both recovery inputs on the local machine.

## Setup and updates

| Route | Request | Response |
|---|---|---|
| `GET /api/setup/status` | | `{ is_macos, accessibility_granted, accounts_count, cli_installed, cli_path, cli_path_hint?, skills_installed, notifications_enabled, launch_at_login, ready_count, total_steps }`. `cli_path_hint` (Windows only): what to do when the folder of the CLI is not on `PATH`; `cli_installed` is false then. |
| `POST /api/setup/open-settings` | `{ pane: "accessibility"\|"notifications" }` | `{ ok }` (macOS) |
| `POST /api/setup/install-cli` | | `{ ok, cli_path, skills_installed, status }` |
| `POST /api/setup/autostart` | `{ enabled }` | `{ ok, launch_at_login, status }` |
| `POST /api/setup/app-ax` | `{ trusted }` | `{ ok, trusted }` |
| `POST /api/app/dictation` | | `{ ok }`: starts or ends the system's dictation in the focused text field of the desktop app (macOS dictation, Windows voice typing); `ok: false` without a shell |
| `POST /api/app/quit` | | `{ ok }`: asks the desktop shell to quit; `ok: false` (and nothing happens) when the server runs without a shell |
| `GET /api/app/update` | | `{ version, phase, sessions, terminals }` of the update the desktop app has downloaded, `phase` `ready` \| `installing` \| `failed`, and how many working sessions and open terminals a restart ends; `null` without one |
| `POST /api/app/update` | | `{ ok }`: installs it and restarts the app, which stops the sessions it runs; `ok: false` without a downloaded update or while it is being installed |
| `GET /api/update/status` | | `UpdateStatus` |
| `GET /api/update/check?force=1` | | current `UpdateStatus`. With `force=1` in the desktop app, the app's own updater looks for a new version first and downloads it. The built-in HTTP updater is disabled in this build. |
| `POST /api/update/apply` | | `400 { "error": "Self-update is not available in this build of SeeAgents" }` |
| `PATCH /api/update/prefs` | `{ auto_check?, auto_install_releases? }` | `UpdateStatus` |

`POST /api/setup/install-cli` links the running executable. When called from the desktop
app, the linked executable handles the same commands as the root Cargo binary, including
`cook`, `status`, `refresh`, `delegate`, `--mcp` / `mcp` and `skill`.

Desktop releases use the Tauri updater. With a signing key configured and `updates.auto`
enabled, the shell checks for and downloads a signed update. “Restart to update” in the
sidebar, in Settings › Updates or in the tray menu installs it.

---

## Embedding (desktop shell)

```rust
let server = seeagents::run(seeagents::ServerOptions {
    static_dir: Some(resource_dir.join("web")),   // built UI
    data_dir: None,                                // default: <OS config dir>/seeagents
    ..Default::default()                           // 127.0.0.1:4747, fallback to a free port
}).await?;
// Open the built UI in the shell's own window. Keep this URL out of logs.
let ui_url = format!("{}/?token={}", server.url(), server.api_token());
window.load(ui_url);                               // the host's WebView navigation call
// on quit:
server.shutdown().await;                           // graceful, removes server.json
```

`ServerOptions { bind, port, port_fallback, static_dir, data_dir, background_tasks, log_to_file, log_to_stdout }`.
`ServerHandle::{ port(), addr(), url(), api_token(), data_dir(), shutdown().await, wait().await }`.
Errors: `ServerError::NotLoopback(ip)` | `ServerError::Bind { port, source }`.

The shell also uses `seeagents::desktop`: `attach_shell()` (the shell owns launch-at-login; the backend stops
writing its own login item and `POST /api/setup/autostart` becomes a no-op), `board().await` (ids, status and
folder name per session, from the same cache as `GET /api/board`, up to ten seconds old while nothing needs it), `open_panes()`, `language()` and
`quit_requested().await` (resolves on `POST /api/app/quit`).

CLI equivalents: `seeagents [--port N] [--no-port-fallback] [--static-dir DIR] [--data-dir DIR] [--no-background]`;
environment: `SEEAGENTS_PORT`, `SEEAGENTS_DATA_DIR`, `RUST_LOG`.

Every command also takes a long option's value as `--name=value`. An unknown option or a value that cannot be
read ends it with exit code 2 and one line on stderr that names it (`approve-hook` ignores its arguments).
`seeagents delegate` and `seeagents --mcp` end the agents they started when they get Ctrl+C, SIGTERM or SIGHUP,
with exit code 130, 143 or 129. SIGHUP stays ignored under `nohup`. In the answer of `delegate --json`,
`usage.input_tokens` includes what was read from and written to the cache. `usage.session_total` is true when the
numbers are those of the whole session, not of this run: Codex reports only that for a session it resumes.

## Phone access (preview, off by default)
Use the authenticated loopback API to choose a transport, create a pairing offer or
remove a device. A new installation needs direct access, a relay URL or explicit LAN access.

| Route | Request and result |
| --- | --- |
| `GET /api/remote` | Status object with `enabled, lan_http, address, relay_url, relay_connected, direct: {on,url,state}, offer_expires_at, devices: [{id,name,paired_at,last_seen}], max_devices`. Address, relay URL, offer expiry and last seen can be null. |
| `PUT /api/remote/lan` | `{"allow":true}` opts into plain HTTP on the LAN. False closes the LAN listener. Returns status. |
| `PUT /api/remote/direct` | `{"on":true}` (`409 phone_lab_off` while `labs.phone` is not true) turns phone access on and publishes the relay inside the app through Tailscale Funnel; false closes that address (and phone access, if neither a relay nor LAN access is set). Returns status. `direct.state` is `off`, `starting`, `not_installed`, `not_running`, `needs_approval` (with `approve_url`), `port_busy`, `failed` (with `detail`), `opening` (published, but not yet seen from the internet) or `ready` (with `confirmed`; false when the check did not succeed within three minutes). No QR is made before `ready`. The configured relay is not used while this is on. |
| `POST /api/remote/direct/open-tailscale` | Opens the Tailscale app (macOS, Windows). `404 tailscale_not_opened` otherwise. |
| `PUT /api/remote/relay` | `{url}` sets the HTTPS relay URL (`http` also accepted for `localhost` or `127.0.0.1`). Use `null` to clear it. A URL turns direct access off. Returns status or `400 bad_relay_url`. |
| `POST /api/remote/pair` | Enables access and replaces the previous offer. Returns `{url, qr_svg, address, expires_at, via}`, with `via` equal to `lan` or `relay`. Possible failures include `409 phone_lab_off` (see `labs.phone`), `409 lan_http_off`, `409 direct_not_ready`, `503 no_lan_address`, and `503 lan_bind_failed`. |
| `POST /api/remote/disable` | Stops LAN and relay access and cancels the current offer, and turns direct access off. Returns status. Paired devices and their keys are kept and can reconnect when access is enabled again. |
| `DELETE /api/remote/devices/{id}` | Revokes that device's pairing. It must pair again for access. Returns status or `404 device_not_found`. |

The **LAN phone listener** serves the web app over plain HTTP on the advertised private
address (preferred port 4748). It checks the peer address, the advertised `Host`, and
`X-SeeAgents: 1` on methods other than GET and HEAD. Phones derive a one-use proof from
the pairing QR and use their per-device key for RPC and events.

A phone can only return to the address it paired on, so the server remembers the address
each LAN phone last used. There is one listener. At the start and in regular checks it
takes the first of these that the computer has:

1. the address in use, while a paired phone uses it
2. the address of the paired phone seen last
3. the address in use
4. the private address of the default route

So a dock or a VPN that takes the default route moves nothing. When the listener moves or
its address is gone, a LAN pairing offer ends. Without any address, `address` is null. A
pairing QR shows the address in use. If a new phone cannot reach it because it belongs to
an earlier phone, remove that phone, then disable phone access and pair again.

| Phone route | Request | Response |
| --- | --- | --- |
| `POST /m/api/pair` | `{proof, name?}` | `{device_id, box}`. Unwrapping `box` with the QR-derived key yields the device key. |
| `POST /m/api/rpc` | `{device, env}` where `env` seals `{ts, rid, method, path, body?}`. For the board, use `method: "GET"` and `path: "/api/board"` inside the envelope. | `{env}` sealing `{rid, status, body}` |
| `GET /m/api/events?device=…&n=…&c=…` | fresh device-key proof for the event stream | SSE, one encrypted `{n,c}` envelope per data event |

A paired phone can read transcript events, subagents and diffs for Claude, Codex
and Antigravity. To follow a live reply, the phone requests a watch over RPC and
receives snapshots on the encrypted event stream. The desktop applies the current
`privacy.redactSecrets` and `privacy.mask` (email masking) to notice and live snapshot
text at delivery, including notice history and relay pushes.

Outside Local session mode the phone can start a session in a folder already used
by a session on the board. A folder no longer on the board returns
`403 folder_not_on_board`. The phone shows that saved folder as unavailable until
the user selects a listed folder. In Local session mode, `/api/sessions/new` and sends
that fork, set `resume_at` or specify a different `resume_id` return
`403 local_session_creation`. Sends must resume the same shared session. If sharing
ends before the send reaches the desktop, it returns `403 session_not_shared`.
If the phone already knows Local session mode is on, it keeps a fork draft in
the composer without sending it. Otherwise a send consumes the fork choice once,
including a queued `/fork`. For either refusal, as for any other answer that says the
message was not sent, the phone marks the outbox row as failed with the reason. Retry repeats the
original request, including its fork choice, without restoring it to the composer.
Handoff and rewind routes are unavailable over phone RPC in either mode.

The relay has its own transport endpoints. [Phone protocol and transport details](REMOTE-PROTOCOL.md)

### Dev servers on a phone

A dev server of this computer (`http://localhost:4801`) can be opened on paired phones for a
limited time. SeeAgents then listens on a port of 48100–48199 at this computer's Tailscale
address and, while `lan_http` is on, at its private LAN address, and passes requests on to
`127.0.0.1:<port>` or `[::1]:<port>`. The relay carries none of it. Nothing is open by
default, and a restart closes everything.
[How it is protected, and what it does not protect against](REMOTE-PROTOCOL.md#dev-servers-on-a-phone-previews)

| Route | Request and result |
| --- | --- |
| `GET /api/previews` | `{phone_access, phones, kinds, lan_blocked, max, previews: [{port, ends_at, addresses: [{kind, address}]}]}`. `kind` is `tailnet` or `lan`, `address` the `ip:port` a phone opens. `kinds` lists how phones could reach this computer now. `lan_blocked`: a phone paired by an earlier version may keep its key at the LAN address, so no page is served there. A preview without addresses stays allowed and opens when there is one. |
| `POST /api/previews` | `{port, hours}` with `hours` 1 (default), 8 or 24. For a port already allowed the time starts again. Returns the same object as GET, or `400 bad_request`, `409 preview_phone_off`, `409 preview_no_phone`, `409 preview_port_refused` (SeeAgents or an agent listens there), `409 preview_ports_unknown` (that cannot be told, e.g. on Linux without `lsof`) or `409 too_many_previews` (more than 10). |
| `DELETE /api/previews/{port}` | Ends it and cuts its open connections. Returns the same object. |

A phone cannot call these. Over RPC it can read `GET /api/phone/previews`
(`{previews: [{port, ends_at, addresses}]}`) and get a single-use link ticket with
`POST /api/phone/previews/ticket` and `{port}`: `{ticket, port, ends_at, addresses}`, or
`404 preview_not_allowed`. A desktop without this feature answers `403 not_allowed`.

## Data directory and logs

An explicit server `--data-dir` takes priority over `SEEAGENTS_DATA_DIR`. Defaults are
`%APPDATA%\seeagents` (Windows), `~/Library/Application Support/seeagents` (macOS),
and `$XDG_CONFIG_HOME/seeagents` or `~/.config/seeagents` (Linux).

| File | Content |
|---|---|
| `store.json` | accounts (with credentials), promos, notification switches, settings. Never read it from tools. While it cannot be written, a login renewed by a quota check is kept in memory and saved with the next change. A file that can not be parsed is copied to `store.json.corrupt-<time>` before a fresh one is started. |
| `chat-recovery.sqlite3` | send receipts and the last saved replies. A damaged file is renamed to `chat-recovery.sqlite3.corrupt-<time>` and a fresh one is started. |
| `server.json` | port and pid of the running server |
| `logs/seeagents.log` | JSON lines, rotated at 2 MiB, 5 old files kept (`.1` … `.5`) |

Logs hold counts, durations, ports, setting names and error kinds only. Transcript text, prompts,
commands, tokens and emails are never logged; as a second check every line passes the redaction
rules before it is written (a line the rules would change is masked or withheld).

## Redaction

Board card text and freshly parsed transcript events apply pattern-based masking when
`privacy.redactSecrets` is enabled. The legacy session list and detail may return
original text in titles, message previews and `messages[].text`. Owned-session live
messages can also contain raw prompts and replies. Cached event pages can retain the
masking level used when they were first parsed. On paths that apply masking, the
following patterns are replaced with `[REDACTED]`.

- known token prefixes (`sk-…`, `ghp_…`, `github_pat_…`, `xox?-…`, `AKIA…`, `AIza…`, `glpat-…`, …), JWTs, PEM blocks
- `key=value` / `key: value` / `--key value` where the key ends in `api_key`, `token`, `secret`,
  `password`, `passwd`, `pwd`, `private_key`, `access_key`, `credentials` (Korean `비밀번호`, `암호` too)
  and the value is not a placeholder (`$VAR`, `<your-key>`, `true`, …) or a code expression
- `Authorization: Bearer|Basic …`, `Cookie:` headers, passwords inside URLs (`scheme://user:[REDACTED]@host`)
- strings of 32+ characters that mix upper case, lower case and digits with high entropy
- email addresses and phone numbers

Ordinary prose ("token count", "the password field"), dates, IP addresses, commit hashes, UUIDs
and `git@host:repo` remotes are left alone.


### Git worktree lifecycle

All routes use the existing local API authentication and write header. Paired phones
may only list worktrees for a repository containing one of the board's folders;
setup commands and outputs are desktop-only.

| Route | Request | Response |
| --- | --- | --- |
| `GET /api/worktrees` | query `cwd`, optional `base` | `{ root, base, branches, worktrees, setup }`; paths, branches, ahead/behind, changed count, unintegrated commits, lock/prune state and last activity in Unix milliseconds |
| `POST /api/worktrees` | `{ cwd, name, base?, auto? }` | `{ path, cwd, folder_missing, branch, copied, skipped, setup, setup_job? }`. `path` is the top of the worktree and `cwd` the folder in it that matches the request’s; when that was never committed, `cwd` is the top and `folder_missing` names the folder. `409 branch_exists` when a branch has that name or one that Git cannot keep beside it (`a` and `a/b`), `409 worktree_exists` when its folder is taken. With `auto: true`, for a name nobody typed, a taken one gets a number instead: `name-2`, `name-3`, … |
| `POST /api/worktrees/remove` | `{ cwd, path, force?, delete_branch? }` | `{ ok, branch_deleted, branch_note }`; 409 `worktree_unsafe` with `changed`, `unpushed`, `ignored` and `submodules` before force. `ignored` names up to 20 Git-ignored files and folders found only there, which `changed` counts too; folders that tools make again, such as `node_modules`, are left out. `submodules` is true when it has submodules that were filled in: Git removes it only by force, and commits made inside them are lost with it |
| `GET /api/worktrees/pending/{id}` | — | the answer of a create or remove request that took long, or 202 `{ pending }` again; 404 when the ID is unknown (after a restart, for one) |
| `POST /api/worktrees/prune` | `{ cwd }` | `{ ok, pruned }`; stale registrations only |
| `POST /api/worktrees/setup` | `{ cwd, path, approve?, commands? }` | setup job; approval must include the exact displayed command list |
| `GET /api/worktrees/setup/{id}` | — | `{ id, path, commands, step, done, ok, output }` |

`POST /api/worktrees` and `POST /api/worktrees/remove` answer within about 20 seconds. If the
work is not done by then, the answer is 202 `{ pending: "<id>" }`. The work goes on, also
when the client goes away, and `GET /api/worktrees/pending/{id}` waits up to 20 seconds
for its answer; ask again on another 202. Git gets ten minutes to write or delete the
checkout (`git_timeout`). When creation fails or is cut off, the folder and branch it made
are removed again.

Repository filters do not run on creation, so Git LFS files stay pointers. One of them is
then named in `skipped` with the reason `lfs_pointer`; run `git lfs pull` in the worktree.

In the main repository checkout, put `{ "worktree": { "copy": [".env"], "setup": ["npm ci"] } }`
in `.seeagents.json`, and/or list literal relative paths in `.worktreeinclude` (one
per line, comments start with `#`). Only git-ignored, existing files inside the
repository are copied, never over an existing path. Symlinks, Git metadata and
oversized copies are skipped. Shell commands run in the new checkout, with the
server's own `PATH` followed by the usual install folders (`~/.bun/bin`,
`/opt/homebrew/bin`, …), after the user approves the exact command list for that repository. A changed command
list requires approval again. Approved hooks run on subsequent creation;
the UI polls the job to show progress and output. The UI keeps branches when
removing checkouts and never force-removes a batch.
