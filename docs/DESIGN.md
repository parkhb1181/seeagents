# SeeAgents — Product & Design Spec (v1.0 target)

SeeAgents is a local-first desktop app (Windows + macOS) that lets a developer **see and steer every running
Claude Code / Codex / Antigravity agent session and its subagents in one window**, and **know which AI account to
use next** (multi-account quota advisor inherited from nocap). It never proxies model traffic; it reads local
session logs and calls each provider's official usage endpoints.

Visual source of truth: the design canvas files (kept outside this repository)
(`Split.dc.html` main split workspace, `Single.dc.html`, `Accounts.dc.html`, `Settings.dc.html`, `Tray.dc.html`,
`Brand.dc.html`, `Legend.dc.html`). They are HTML mockups: read their markup/inline styles and the `renderVals()`
data for structure, copy and behaviour. Brand SVGs: `web/public/brand/*.svg`.
`Main.dc.html` (right-rail tree) is an older direction — do not build it.

## 1. Brand

- Name: **SeeAgents** (one word, capital S and A). Wordmark = "S" + two-eye glyph + "Agents"; the "ee" is always the
  eye glyph, never typed letters. The letters are outlines of Nunito Black, and the eyes
  are as tall as the small letters with a ring in the text colour. Accessible name of the wordmark is "SeeAgents".
- Mark: two neon-lime eyes with ink outlines and transparent surroundings, looking right. Small (≤24px) variant has
  bigger eyes, thicker outline, no glint. The mark keeps the same eyes for every session state, including in the tray.
  SVG geometry: `web/public/brand/seeagents-mark.svg` and `web/public/brand/seeagents-mark-small.svg`.
- App launchers and the favicon show only the neon eyes on a solid black background. The source is `web/public/brand/seeagents-launcher.svg`.

## 2. Design tokens

Everything is neutral: white or near-black for reading, one gray for the frame, ink for the main button. Colour
is left for what needs an eye: lime for a session that waits for you, red for one that failed, amber for a limit
that runs low. Provider marks keep their own colours. The source is the top of `web/src/index.css`.

| token | light | dark | use |
|---|---|---|---|
| `--bg` | `#FFFFFF` | `#111111` | reading area, pages |
| `--surface` | `#FFFFFF` | `#181818` | raised controls, dialogs |
| `--surface-2` | `#F3F3F3` | `#202020` | code blocks, own messages, the QR panel |
| `--chrome` | `#F6F6F6` | `#0B0B0B` | sidebar, settings menu |
| `--chrome-3` | `#E5E5E5` | `#262626` | selected and hovered rows |
| `--border` | `#E6E6E6` | `#2A2A2A` | 1px dividers |
| `--text` | `#141414` | `#EDEDED` | |
| `--text-2` | `#5C5C5C` | `#A6A6A6` | secondary (≥4.5:1 on its surface) |
| `--accent` | `#141414` | `#EDEDED` | primary button (one per place), current step |
| `--brand-lime` | `#B6FF00` | `#B6FF00` | the logo, the waiting mark, the #1 account, a phone just connected |
| `--needs` | `#8F4A00` | `#E6A95A` | text of warnings and low limits |
| `--failed` | `#B3261E` | `#F0827B` | failed, destructive actions |

Session marks: waiting = lime disc, failed = red square, working = a full ring with a turning quarter, done and not
yet read = small ink disc, done or stopped = no mark, unknown = dashed ring. The name of the status is in the row's
tooltip and for screen readers.

Rules: lime is never text or a thin line on white (1.2:1) and never a large field. No card around what a rule or
space can separate. Selected rows use a quiet neutral fill without a side rule. Status is shown by **shape + label**, never
colour alone. Fonts: Noto Sans KR/system UI for text, JetBrains Mono (or system mono) for code, Space Grotesk 700 for
the wordmark. Radius 6 (controls) / 8 (cards). Touch targets ≥ 32px desktop, ≥ 44px for primary actions.

## 3. Screens & routes (hash router is fine)

1. **Workspace `#/`** — default. **No top bar**: everything lives in the sidebar, as in the Claude desktop app.
   There is no Single/Split switch; one pane is simply a split of one.
   - **Sidebar (256px, collapsible to a 48px icon rail)**: head = logo + collapse button; New session, Phone (with the experiment on), More
     (commands, artifacts, scheduled, plugins); search; sessions under their folder's name. A folder's count, fold
     and menu appear when it is pointed at. Row = status mark, title, provider mark at the right.
     **Foot**: the first three accounts with their plan-wide limit ("71% left") and its reset, then the
     "Accounts & limits" link and the settings gear.
     Click = open in focused pane. **Drag a row onto a pane** (Claude-desktop style): a name chip follows the
     pointer; nothing is drawn on a pane until the pointer is over it, then only the area the session would take is
     tinted, with one label — centre = whole pane, "Open here"; outer 25% at the left/right = that half,
     "Split view" (inserts a new pane on that side; hidden for new panes at the connected-display limit). Implement with mouse events, not HTML5 DnD.
     Keyboard alternative: row context menu / `Ctrl+\` = open focused sidebar row in a new pane.
   - **Split view**: eight panes on one display, twelve on two, and sixteen on three or more, **no gaps**, 1px dividers, each column a full session pane. Focused pane = 4px accent
     top bar + bold title. Pane header: status dot, "folder · title", ▾ (switch session), diff, terminal, close.
   - **Pane body** (scrolls, sticks to bottom while new events arrive unless the user scrolled up):
     user bubble (right), assistant text (Markdown, GFM), collapsed "Ran N commands ›" groups (expand to list
     `$ cmd → result`), "N files changed" card (+/− counts), error lines, a one-line "⑂ delegated to N subagents"
     note where a Task/subagent was spawned, "Load earlier" at top (400 events per page, from the backend).
   - **Agents** in the sidebar shows a robot and a count of running sessions and subagents. Select a session
     or an indented child from its popover to open a resizable right panel alongside the current pane. On narrow
     screens the panel overlays the workspace. Sessions show their transcript. Children show the task, progress,
     tool count, token estimate and read-only events from `/api/sessions/{p}/{id}/subagents/{aid}`.
   - **Composer** uses the same input and control row for Claude, Antigravity and Codex. The footer contains
     the model and effort, permission mode and one context ring. Hover or click the ring for context usage,
     input and output tokens, and cache reads and writes.
     Sending uses the existing resume endpoint. **If the session is being written by an external process (terminal
     / desktop app), do not send** — show "Running in <terminal/app> — sending here would fork the conversation"
     + "Go to window" button.
   - **Needs-input**: requests of other sessions are a bar over the panes, headed "Request from another session"
     while a conversation is open. The open session's own request is above its composer. If the session was started
     in another app we cannot answer it: the card says so and offers "Open that window" instead of Allow/Deny.
2. **Accounts `#/accounts`** — beside the sidebar. A table in the order to use the accounts: place (the first
   on a lime square), account with the reason, 5-hour, weekly and by-model limits, actions. Numbers are what is
   left; each limit has its reset and, when it will run out first, when. Sync time, pace and CLI profile are in the
   row's details. Narrow: the limits go under the name.
   **Phone `#/mobile`** — beside the sidebar, once Settings › Labs turned it on; until then the page only links there. Three steps: install Tailscale and sign in, open the address, scan the
   QR. Only the current one has text and a button; done ones get a check. The panel at the right holds an example of
   the phone until the QR is there, then the QR, then the confirmation. A phone reaching the computer through a relay
   or the Wi-Fi sees the QR first and the Tailscale steps folded.
   **On the phone**: requests on top with full-width buttons, then sessions that wait, failed or run with folder and
   status in words, then the folders. New session is the button at the bottom.
3. **Settings `#/settings`** — sections exactly as `Settings.dc.html`: General, Accounts & providers,
   Sessions & agents, Notifications, Privacy, Shortcuts, Updates, Labs (off by default: the phone connection), About. Phone appears as a section while its
   experiment is on. Persisted via `/api/settings`.
4. **Tray popover `#/tray`** (380×600, frameless window in the desktop shell): logo + overall quota %, "Use next"
   card, needs-attention agents (max 5, click opens main window on that session), per-account 5h/weekly bars,
   footer Settings · Quit.
5. **First run / onboarding**: no account and nothing open → a short table, one line each with what was found and its buttons:
   agents installed, sessions (find one started in any app, or a new one) and, marked optional, the quota (find logins on
   this computer, POST /api/discover, or add an account). No mascot, slogan or prose. What is read and sent is folded under it.

Empty states: no sessions ("No agents running — start Claude Code or Codex in any terminal"), backend unreachable
(retry), loading skeletons. Errors are inline, never blank screens.

## 4. i18n

Languages: `ko`, `en`, `ja`, `zh-CN` (default = OS language, fallback `en`). All UI strings in
`web/src/i18n/<lang>.json`; no hard-coded UI text in components. Dates/times/relative times via `Intl`.
Backend returns **codes + params**, not sentences, for anything new (status, event kinds, redaction marker
`[REDACTED]` which the UI renders as a localized "hidden" chip). Existing advisor text may stay server-built but must
accept `lang` ∈ {ko,en,ja,zh-CN} and fall back to `en`.

## 5. Accessibility

Real buttons/links, visible focus ring (2px ink + 2px accent offset), `aria-current` on selected nav/pane,
`role="switch"` toggles, live region announcing status changes politely, all icons-only controls have labels,
keyboard: `Ctrl+K` search, `Ctrl+\` split, `Ctrl+1..9` focus pane, `Ctrl+W` close pane, `Ctrl+Shift+J` (or `U`) next
needs-input, `Esc` closes overlays. Respect `prefers-reduced-motion`.

## 6. API contract (backend ↔ web)

Existing routes stay. `/api/board` and the subagent route are the source for the workspace (read their Rust types
in `src/board/mod.rs`; changes must be additive). New:

```
GET  /api/settings            -> Settings (full object, defaults filled)
PATCH /api/settings            <- partial Settings (deep-merge) -> Settings
GET  /api/meta                 -> { version, platform: "windows"|"macos"|"linux", locale, dataDir }
POST /api/sessions/focus       <- { provider, id } -> focuses the owning terminal/app window if possible
                                   (Windows: bring the owning process' top-level window forward; else open the
                                   native deep link), returns { ok, method }
```

Settings shape (camelCase JSON):
```
{ language: "system"|"ko"|"en"|"ja"|"zh-CN", theme: "system"|"light"|"dark", launchAtLogin: bool,
  defaultView: "split"|"single"|"accounts", sendKey: "enter"|"shiftEnter"|"modEnter",
  trayIcon: "faceAndPercent"|"face"|"percent", clock: "24h"|"12h",
  providers: { codex: bool, claude: bool, antigravity: bool }, credentialVault: bool,
  sessions: { extraClaudeRoots: [str], extraCodexRoots: [str], claudePath: str|null, codexPath: str|null,
              staleMinutes: 30, doneHideMinutes: 0, boardHours: 720, processProbe: bool, restoreLayout: bool },
  layout: { view: "split"|"single", panes: [ {provider, id} ], focus: 0, sidebarOpen: bool },
  notifications: { needsInput, failed, done, limitLow, bankedExpiry, renewal, codexForecast: bool, quietHours: { enabled, start:"22:00", end:"08:00" } },
  refresh: { quota: "adaptive"|60|120|300|900|1800 },
  privacy: { mask: bool, redactSecrets: bool, telemetry: false },
  updates: { auto: bool, channel: "stable"|"preview" } }
```

Security (local API): bind 127.0.0.1 only; reject requests whose `Host` is not `127.0.0.1:<port>`/`localhost:<port>`
(DNS-rebinding); all non-GET requests must carry header `X-SeeAgents: 1` (blocks cross-site form posts); no CORS.

## 7. Definition of done for v1.0

- `cargo test` + `cargo clippy -- -D warnings` clean; `npm run build` (tsc + vite) clean; web unit tests for
  i18n completeness (every key in every language) and reducers.
- Windows installer (NSIS `.exe` + `.msi`) builds locally; app starts, tray shows the eye icon, main window loads,
  settings persist across restart, autostart toggle works, single instance.
- No transcript content, tokens or credentials ever leave the machine or appear in logs.
