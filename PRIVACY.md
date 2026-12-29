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
  credential vault when enabled) — sent only to that provider: to read usage, the account profile and reset
  credits, and, for an account you choose to run sessions with, to sign in its official CLI. For that SeeAgents
  keeps a private login file for the CLI in its own data folder.
- On a new installation SeeAgents reads no login until you choose **Find logins on this computer** or add an account. Where
  nocap or token-radar, which SeeAgents grew out of, was used before, their saved account list is copied once on
  the first start and those accounts count as connected. Once
  an account is connected, it looks for these logins by itself when it starts and every 10 minutes after that, for
  the providers turned on in Settings, and adds the accounts it finds. An account you remove is not added again this way; it
  comes back only when you search for logins or connect it yourself.

Reading never changes these files. SeeAgents writes outside its own folder only when you act or turn a
setting on:

- **Move to Trash** moves that session's original transcript (and a Claude session's subagent folder) to the
  system trash. For Antigravity this moves the app and CLI transcript exports for that session. The native
  conversation database and artifacts stay in place. Restoring the transcript brings it back in SeeAgents.
- Sessions you start, continue, rewind or fork from SeeAgents run the official `claude` / `codex` / `agy` CLI,
  which writes its own transcript as usual. Rewind restores files from that session's checkpoint.
- **Git checkpoints**: before sending a message to a session it runs in a Git repository or rewinding files,
  SeeAgents tries to snapshot the session folder, including tracked files and untracked files Git doesn't
  ignore. With an untracked file over 20 MiB in the folder, no snapshot is taken.
  It stores commits in the project's own `.git` under `refs/seeagents/checkpoints/<provider>/<session>/<n>`.
  It keeps the latest 50 per session with no time limit. Use **Move to Trash** in SeeAgents to remove the
  session's checkpoint refs. Cleanup depends on SeeAgents being able to find and update the repository. When the
  session's folder is gone, as after its worktree was removed, SeeAgents looks in the repositories it knows. It
  tells you when checkpoints may have stayed.
- **Automatic cross-model delegation** (off by default) puts a skill file in `~/.claude/skills` and
  `~/.codex/skills`, and removes it when turned off.
- **Phone approvals** (off by default) adds a permission hook to `~/.claude/settings.json`, and removes it when
  turned off.
- **Install CLI** links the `seeagents` command into `~/.local/bin` (a copy on Windows) and copies the quota skill
  into the agent folders that exist.

## What it sends

- Usage/quota requests to each connected provider (Anthropic, OpenAI, Google), authenticated with your own login.
  They go to undocumented APIs, the ones the provider's own app uses, under the same client name. Nothing else is attached.
- Public reset-news requests to codex-reset.com and Reddit (r/ClaudeAI, r/google_antigravity), without any personal
  data: when the app starts and at most every 10 minutes while it runs. Turn them off under *Settings → Privacy →
  Reset news*; local session mode turns them off too.
- Update checks (desktop app, when "Automatic updates" is on or you choose "Check for updates"): a request for
  `github.com/parkhb1181/seeagents/releases/latest/download/latest.json`. A new version is downloaded in the
  background; it is installed only when you choose to. Nothing about you or your sessions is attached.
- GitHub, for the pull request and checks shown in Review: opening Review in a folder runs your GitHub CLI
  (`gh pr view`, `gh pr checks`) when it is installed. It asks GitHub about the current branch with your own login.
  The pull request card on a session row does the same (`gh pr view`) for the pull requests that session opened, when
  you open the card.
  Committing, pushing and opening a pull request happen only when you choose them.
- **The microphone button** in the desktop app starts your system's dictation; what it sends is up to macOS or Windows.
  In a browser it uses that browser's speech recognition, which may send the sound to its maker (Chrome: Google).
  SeeAgents itself gets only the text and records no sound.
- No analytics or telemetry.

Conversation content, prompts and file contents leave this computer only through something you start or turn on:

- **Session messages and handoffs** go to the selected agent through its provider. Switching agents sends the
  new provider the working folder path (up to 512 characters) and excerpts from up to 6 user requests
  (the most recent ones, and in a longer conversation also up to 2 of the first ones, however far back they are; 1,500 characters each), 3 replies (1,600 each), 12 distinct recently edited file names (240 each) and
  3 failed tool results (480 each). SeeAgents always masks detected secrets in this handoff context.
  Local session mode limits paired phones to the sessions you shared with them (previews of images a phone
  already received the name of stay available to it until the image is deleted), and blocks external
  notifications and opening sessions in provider apps. To cut a phone off, remove it in the phone settings. Model requests remain subject to the provider’s retention policy.
- **Delegation** (`seeagents delegate`, the delegation skill or MCP tool) hands the task text to the other
  provider's official CLI, which sends it to that provider like any session you run yourself. An answer too long to
  hand back whole is also kept as plain text in `delegate/` in the app data folder until you delete it.
- **Phone access**: a paired phone reads and sends session content, sees your accounts (email, plan, billing dates,
  usage; also in local session mode), and can change a session's permission mode. Over the relay it is end-to-end encrypted
  between your computer and the phone; the relay cannot read messages, but it
  handles what it needs to deliver them: ids of the computer and the phone, hashes that check their access, when the
  computer was last connected, the phone's name while pairing, and the browser's push address and keys if you turn
  on notifications. All but the name are stored on the relay. With direct access through Tailscale, that relay runs inside SeeAgents
  and keeps this data in `phone-direct/` in the app data folder. The computer then has a public address, which
  contains its Tailscale name and is listed in public certificate logs; to see whether it opens from the internet, SeeAgents
  looks that name up at Cloudflare's public DNS (`cloudflare-dns.com`) each time it opens; Tailscale passes the still-encrypted connection on,
  and notifications go from your computer to the push service of the phone's browser (Google, Apple, Mozilla or Microsoft).
  Direct Wi-Fi pairing
  serves the pairing page over plain HTTP on your local network.
- **External notifications** (ntfy or a webhook) send what you chose in Settings, such as session titles and
  projects.

SeeAgents sends a provider login token only to the provider that issued it. Prompts, handoff context and notifications can contain project paths or other details you include.

## What it stores

In the app data folder (Windows `%APPDATA%\seeagents`, macOS `~/Library/Application Support/seeagents`):
settings, connected-account records (OAuth tokens you added through SeeAgents, file permission 0600 on
macOS/Linux), the local conversation-text search index (`search.db`, permission 0600 on macOS/Linux),
and error logs. The index contains user/assistant message text for enabled transcript folders, updates locally
in the background, and applies the current secret-redaction setting when displaying search results. Logs contain error types, code locations, and in some errors the message of the failed tool or a project folder's
path — not conversation text, tokens or emails.

For chat recovery, `chat-recovery.sqlite3` records send receipts and the last saved reply. Pending message and reply bodies are encrypted with a key from `recovery-key` in the same folder. If that file is damaged, it is kept beside the new one as `chat-recovery.sqlite3.corrupt-<time>` until you delete it. `conversation-links.json` associates the provider session IDs that make up a continued chat. `conversation-branches.json` does the same for a rewind or branch of one. The web UI also keeps local drafts so it can restore an unfinished message after a restart. A paired phone keeps the last session list and the most recent part of one conversation (up to 512 KiB), encrypted with a key from the pairing, to show them while it reconnects; it stops using them after 24 hours and deletes them when the computer no longer accepts the phone. Provider-managed transcripts remain in the provider’s own log folders.

Each scheduled run's prompt is stored as plain text in `schedules.json` in the app data folder until you
edit the prompt or delete the schedule. Disabling a schedule keeps its prompt.

SeeAgents copies attached files to `attachments/` in the app data folder (up to 10 MiB per file, permission
0600 on macOS/Linux). At startup, the server removes copies last modified more than seven days ago.

## Local API

The background service listens on `127.0.0.1` only. If you turn the phone connection on, phones reach it in one of
three ways: on the same Wi-Fi, through a relay you run, or through the relay inside SeeAgents that Tailscale publishes
on the internet. Only paired phones get past that relay, and only to the requests a phone may make. The service rejects requests
with a foreign `Host` header, and requires a custom header on every state-changing request, so web pages you visit
cannot drive it.
