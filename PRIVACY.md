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

Reading never changes these files. SeeAgents writes outside its own folder only when you act or turn a
setting on:

- **Move to Trash** moves that session's original transcript (and a Claude session's subagent folder) to the
  system trash. For Antigravity this moves the app and CLI transcript exports for that session. The native
  conversation database and artifacts stay in place. Restoring the transcript brings it back in SeeAgents.
- Sessions you start, continue, rewind or fork from SeeAgents run the official `claude` / `codex` / `agy` CLI,
  which writes its own transcript as usual. Rewind restores files from that session's checkpoint.
- **Automatic cross-model delegation** (off by default) puts a skill file in `~/.claude/skills` and
  `~/.codex/skills`, and removes it when turned off.
- **Phone approvals** (off by default) adds a permission hook to `~/.claude/settings.json`, and removes it when
  turned off.
- **Install CLI** links the `seeagents` command into `~/.local/bin` (a copy on Windows) and copies the quota skill
  into the agent folders that exist.

## What it sends

- Usage/quota requests to each connected provider's official endpoint (Anthropic, OpenAI, Google), authenticated
  with your own login. Nothing else is attached.
- Optional public reset-news requests (codex-reset.com, public community feeds) without any personal data.
- Update checks (desktop app, when "Automatic updates" is on): a request for
  `github.com/parkhb1181/seeagents/releases/latest/download/latest.json`, and the installer download when you
  choose to update. Nothing about you or your sessions is attached.
- No analytics or telemetry.

Conversation content, prompts and file contents leave this computer only through something you start or turn on:

- **Session messages and handoffs** go to the selected agent through its provider. Switching agents sends a summary of recent conversation context to the new provider. Local session mode blocks SeeAgents phone access, external notifications and opening sessions in provider apps. Model requests remain subject to the provider’s retention policy.
- **Delegation** (`seeagents delegate`, the delegation skill or MCP tool) hands the task text to the other
  provider's official CLI, which sends it to that provider like any session you run yourself.
- **Phone access**: a paired phone reads and sends session content. Over the relay it is end-to-end encrypted
  between your computer and the phone; the relay sees only encrypted envelopes and timing. Direct Wi-Fi pairing
  serves the pairing page over plain HTTP on your local network.
- **External notifications** (ntfy or a webhook) send what you chose in Settings, such as session titles and
  projects.

SeeAgents sends a provider login token only to the provider that issued it. Prompts, handoff context and notifications can contain project paths or other details you include.

## What it stores

In the app data folder (Windows `%APPDATA%\seeagents`, macOS `~/Library/Application Support/seeagents`):
settings, connected-account records (OAuth tokens you added through SeeAgents, file permission 0600 on
macOS/Linux), the local conversation-text search index (`search.db`, permission 0600 on macOS/Linux),
and error logs. The index contains user/assistant message text for enabled transcript folders, updates locally
in the background, and applies the current secret-redaction setting when displaying search results. Logs contain error types and code locations only — never conversation text,
tokens or emails.

For chat recovery, `chat-recovery.sqlite3` records send receipts and the last saved reply. Pending message and reply bodies are encrypted. `conversation-links.json` associates the provider session IDs that make up a continued chat. The web UI also keeps local drafts so it can restore an unfinished message after a restart. Provider-managed transcripts remain in the provider’s own log folders.

## Local API

The background service listens on `127.0.0.1` only, rejects requests with a foreign `Host` header, and requires a
custom header on every state-changing request, so web pages you visit cannot drive it.
