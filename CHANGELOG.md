# Changelog

All notable changes to SeeAgents are listed here. The format follows Keep a Changelog; versions follow SemVer.

## [1.0.0] - 2026-11-29

### Added
- Desktop app for Windows and macOS (Tauri): the backend runs inside the app, the main window remembers its
  size and position, and closing it keeps SeeAgents in the tray.
- Tray popover (left click) with the agents that need attention and per-account limits; right-click menu with
  Open, Settings and Quit, in the app language.
- Notifications when an agent needs input, fails or finishes (respecting the notification settings and quiet
  hours); clicking one opens that session.
- Launch at login, single instance, and signed automatic updates from GitHub Releases.
- Windows installers (NSIS `.exe`, `.msi`); macOS `.dmg`.
- Agent board: Claude Code / Codex sessions grouped by status (running, needs input, failed, stopped, done) with
  subagents, de-duplicated token estimates and per-subagent activity.
- Split workspace: open up to four sessions side by side by dragging them from the sidebar; a one-line subagent
  dock above each composer.
- Tray icon whose expression shows the most urgent session state.
- `SeeAgents --popover` toggles the tray popover from a shortcut or hotkey tool.
- Settings (language, theme, launch at login, thresholds, notifications, privacy, shortcuts, updates).
- Languages: Korean, English, Japanese, Simplified Chinese.
- Windows support for the backend (CLI discovery, process inspection, Claude desktop session index).

### Changed
- No top bar: the logo, collapse button, quota, Accounts and Settings live in the sidebar (head and foot), and the
  Single/Split switch is gone; one pane is a split of one.
- Dragging a session previews only the area it would take ("Open here" in the centre, "Split view" at either edge)
  and can insert a pane on the left as well as the right.
- Colours follow 60:30:10: warm neutrals, a soft sage frame, and lime only for small marks; the logo keeps the neon.
- UI copy in all four languages uses short, report-style labels instead of sentences.
- The SwiftUI macOS wrapper (`macos/`) is gone; the Tauri app replaces it on both platforms.
- Forked from nocap 1.1.2 (MIT); renamed to SeeAgents; new brand (two-eye mark, neon-lime accent).
- Secret redaction no longer masks ordinary prose; redacted values show a localized "hidden" marker.

### Fixed
- The agent board no longer stalls the UI while it rebuilds: it is served stale-while-revalidate
  and warmed at startup; a client disconnecting mid-build can no longer wedge later requests.
- An updated UI is no longer hidden behind a cached `index.html`.
- Machine turns that agents inject as "user" messages (task notifications, system reminders, slash-command
  wrappers) no longer appear as your own messages in a transcript.
- The tray's "needs input" mark and the done/failed faces stay legible at 16 px (100 % scale).

### Security
- Local API validates the Host header and requires `X-SeeAgents: 1` on state-changing requests.
- API responses are sent with `Cache-Control: no-store` so session content is never cached on disk.
