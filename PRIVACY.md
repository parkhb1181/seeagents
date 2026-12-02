# Privacy

SeeAgents is local-first. This page lists exactly what it reads, what it sends, and what it stores.

## What it reads (read-only)

- Agent session logs on this computer: `~/.claude/projects/**` (including `subagents/`), `~/.claude/sessions/*.json`,
  `~/.codex/sessions/**`, `~/.gemini/antigravity/**`, `~/.gemini/antigravity-cli/**`, plus any extra folders you add in Settings.
- The Claude desktop session index (Windows: `%LOCALAPPDATA%\Claude-Data\…\claude-code-sessions`, macOS:
  `~/Library/Application Support/Claude/claude-code-sessions`).
- Process metadata of running `claude` / `codex` processes (to tell whether a session is still running), only when
  "Check running processes" is on.
- Login tokens of the AI tools you choose to connect (`~/.claude/.credentials.json`, `~/.codex/auth.json`, the OS
  credential vault when enabled) — used only to call that provider's own usage endpoint.

SeeAgents never writes to, moves or deletes any of these files.

## What it sends

- Usage/quota requests to each connected provider's official endpoint (Anthropic, OpenAI, Google), authenticated
  with your own login. Nothing else is attached.
- Optional public reset-news requests (codex-reset.com, public community feeds) without any personal data.
- Update checks (desktop app, when "Automatic updates" is on): a request for
  `github.com/parkhb1181/seeagents/releases/latest/download/latest.json`, and the installer download when you
  choose to update. Nothing about you or your sessions is attached.
- No analytics or telemetry unless you turn on "Send anonymous usage statistics" (off by default).

Conversation content, prompts, file contents, tokens, emails and file paths are **never** sent anywhere.

## What it stores

In the app data folder (Windows `%APPDATA%\seeagents`, macOS `~/Library/Application Support/seeagents`):
settings, connected-account records (OAuth tokens you added through SeeAgents, file permission 0600 on
macOS/Linux), the local conversation-text search index (`search.db`, permission 0600 on macOS/Linux),
and error logs. The index contains user/assistant message text for enabled transcript folders, updates locally
in the background, and applies the current secret-redaction setting when displaying search results. Logs contain error types and code locations only — never conversation text,
tokens or emails. Delete the folder to remove everything.

## Local API

The background service listens on `127.0.0.1` only, rejects requests with a foreign `Host` header, and requires a
custom header on every state-changing request, so web pages you visit cannot drive it.
