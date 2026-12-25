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
  eye glyph, never typed letters. Accessible name of the wordmark is "SeeAgents".
- Mark: two neon-lime eyes with ink outlines and transparent surroundings, looking right. Small (≤24px) variant has
  bigger eyes, thicker outline, no glint. The mark keeps the same eyes for every session state, including in the tray.
  SVG geometry: `web/public/brand/seeagents-mark.svg` and `web/public/brand/seeagents-mark-small.svg`.
- App launchers and the favicon show only the neon eyes on a solid black background. The source is `web/public/brand/seeagents-launcher.svg`.

## 2. Design tokens

**60 : 30 : 10.** 60% base = warm neutrals for the reading area (panes, cards). 30% chrome = soft sage
(light) or warm neutral gray (dark) for the frame (sidebar, settings menu, tray "use next" card, quota tracks).
10% accent = lime, only on small things.

| token | light | dark | use |
|---|---|---|---|
| `--bg` (60%) | `#F3F4F1` | `#262624` | app background (including dark reading panes) |
| `--surface` (60%) | `#FBFBF9` | `#30302E` | cards, raised controls, light panes |
| `--surface-2` | `#F6F7F3` | `#3A3936` | code/feed blocks, subagent details |
| `--chrome` (30%) | `#E8EDE4` | `#1F1E1D` | sidebar, settings menu, tray pick card |
| `--chrome-ink` | `#1D3A32` | `#C2C0B6` | drop-target pill, quota bars on chrome |
| `--border` | `#E2E5DE` | `#3E3E38` | 1px dividers |
| `--text` | `#16201C` | `#F5F4EF` | |
| `--text-2` | `#56605B` | `#C2C0B6` | secondary (≥4.5:1 on its surface) |
| `--accent` (≤10%) | `#9BD33A` | `#A6E23A` | primary button, focused-pane top line |
| `--accent-neon` | `#B6FF00` | `#B6FF00` | the logo, and the #1 digit on the account rank sticker (lime on its black torn-paper scrap; ranks 2+ stay grey) |
| `--on-accent` | `#111111` | `#1F1E1D` | text/icons on accent — always ink |
| `--running` | `#2563EB` | `#60A5FA` | status running |
| `--needs` | `#B45309` | `#F59E0B` | status needs-input (◆) |
| `--failed` | `#B91C1C` | `#F87171` | status failed (▲) |
| `--stopped` | `#B45309` | `#F59E0B` | status stopped (○ hollow) |
| `--done` | `#71717A` | `#A1A1AA` | status done (✓) |

Rules: the accent is never a large field (no lime cards, tabs or panels); selected sidebar rows use a quiet
neutral fill without a lime side rule. Neon is never text or a thin line on a light surface (1.2:1). Status is shown by **shape + label**, never
colour alone. Fonts: Noto Sans KR/system UI for text, JetBrains Mono (or system mono) for code, Space Grotesk 700 for
the wordmark. Radius 8 (controls) / 12 (cards). Touch targets ≥ 32px desktop, ≥ 44px for primary actions.

## 3. Screens & routes (hash router is fine)

1. **Workspace `#/`** — default. **No top bar**: everything lives in the sidebar, as in the Claude desktop app.
   There is no Single/Split switch; one pane is simply a split of one.
   - **Sidebar (256px, collapsible to a 48px icon rail)**: head = logo + collapse button; search; groups *Needs input
     / Running / Needs attention (failed+stopped) / Done (collapsed, toggle)*; each row = status shape +
     "folder · first request" + "pane N" badge if open; selected row = quiet neutral fill, no lime marker.
     **Foot** (pinned at the bottom): 5-hour quota for the top 3 accounts (thin bars, #1 in lime), then the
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
   - **Needs-input**: show a card above the composer "◆ Waiting for your input" + the pending command text +
     **"Go to window"** (focus the owning terminal/app). Do NOT render Allow/Deny — we cannot answer another
     process's permission prompt. Sessions SeeAgents runs itself are the exception: their asks come through
     its own channel, so the card shows the command / file with Deny · Allow (or the question's choices).
2. **Accounts `#/accounts`** — nocap's dashboard re-skinned, "← Workspace" link instead of a top bar: "Use next"
   #1–#3 cards (#1 = lime top rule + lime rank badge), account cards with
   5h/weekly bars (grey; <20% amber, <5% red), reset times in local TZ, banked resets, 14-day timeline, reset news.
3. **Settings `#/settings`** — sections exactly as `Settings.dc.html`: General, Accounts & providers,
   Sessions & agents, Notifications, Privacy, Shortcuts, Updates, About. Persisted via `/api/settings`.
4. **Tray popover `#/tray`** (380×600, frameless window in the desktop shell): logo + overall quota %, "Use next"
   card, needs-attention agents (max 5, click opens main window on that session), per-account 5h/weekly bars,
   footer Settings · Quit.
5. **First run / onboarding**: if no accounts and no sessions → welcome card: "Detect local logins" (POST /api/discover),
   "Add account", and an explainer of what is read (read-only, local).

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
