# Agent Setup Guide

If a user asked you (Claude Code, OpenAI Codex, Antigravity, Cursor, etc.) to install and connect this app for them, follow these exact steps:

## 1. Check & Install Prerequisites
- **Rust (`cargo` / `rustc`)**: If missing, install via `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y` and source `$HOME/.cargo/env`.
- **Bun** (or Node.js + npm): If `bun` is missing, either install Bun (`curl -fsSL https://bun.sh/install | bash`) or run `npm install && npm run build` inside `web/`.
- **Desktop app toolchain**: Windows needs the MSVC build tools and the WebView2 runtime; macOS needs the Xcode Command Line Tools. Only required for building the desktop app (tray + window).

## 2. Build & Launch
### Desktop app with tray icon (Recommended; Windows and macOS)
```bash
npm ci && npm --prefix web ci
npm run tauri build        # installers in src-tauri/target/release/bundle/
```
Run the installer it produced (ask the user first), or start the app without installing: `npm run tauri dev`.
### Or Web Server Only (`http://127.0.0.1:4747`)
```bash
cd web && bun install && bun run build && cd ..
cargo build --release
./target/release/seeagents
```

## 3. Connect the User's Accounts Automatically
Once `http://127.0.0.1:4747/api/health` returns `{"ok":true}`, read this user's API token
(every `/api` call except `health` needs it; other accounts on the computer do not have it):
```bash
# macOS: "$HOME/Library/Application Support/seeagents"  Linux: "$HOME/.config/seeagents"
# Windows: "%APPDATA%\seeagents"  (or $SEEAGENTS_DATA_DIR when set)
AUTH="Authorization: Bearer $(cat "$HOME/Library/Application Support/seeagents/api-token")"
```

1. **Auto-discover local logins (Codex, Antigravity, Claude):**
   ```bash
   curl -s -X POST -H "X-SeeAgents: 1" -H "$AUTH" http://127.0.0.1:4747/api/discover \
     -H "Content-Type: application/json" \
     -d '{"include_keychain":true}'
   ```
   *(On macOS, this may prompt the user once to click "Always Allow" for Keychain access.)*

2. **Connect extra accounts (same service, multiple accounts — e.g. 2nd ChatGPT in Firefox, Claude Max, 2nd Google/Antigravity):**
   ```bash
   # provider: "codex" | "antigravity" | "claude"
   SID=$(curl -s -X POST -H "X-SeeAgents: 1" -H "$AUTH" http://127.0.0.1:4747/api/oauth/start \
     -H "Content-Type: application/json" \
     -d '{"provider":"codex","label":"Codex #2"}' | python3 -c "import sys,json; print(json.load(sys.stdin)['id'])")

   # browser: "firefox" | "chrome" | "default"
   curl -s -X POST -H "X-SeeAgents: 1" -H "$AUTH" "http://127.0.0.1:4747/api/oauth/sessions/$SID/open" \
     -H "Content-Type: application/json" \
     -d '{"browser":"firefox"}'
   ```
   - For **Codex**, **Antigravity** and **Claude**: the browser callback completes automatically after the user approves (Claude comes back to a one-off loopback port).
   - Only if Claude's session reports `"workflow": "manual_code"` (no loopback port could be opened): ask the user to paste the `code#state` shown by Anthropic, then submit it:
     ```bash
     curl -s -X POST -H "X-SeeAgents: 1" -H "$AUTH" "http://127.0.0.1:4747/api/oauth/sessions/$SID/code" \
       -H "Content-Type: application/json" \
       -d '{"code":"<PASTE_CODE_HERE>"}'
     ```

3. **Verify all connected accounts:**
   ```bash
   curl -s -X POST -H "X-SeeAgents: 1" -H "$AUTH" http://127.0.0.1:4747/api/refresh
   ```

## 4. Connect `seeagents` Directly Inside Your Chat (CLI + Skill — Recommended, Zero Context Overhead)
Just like `ego-browser`, using a thin `SKILL.md` + local `seeagents` CLI gives instant in-chat answers with **zero permanent MCP schema token overhead** and works across Claude Code, OpenAI Codex, Antigravity, and Cursor with zero restart:

1. **Install the `seeagents` CLI symlink on `PATH`:**
   On macOS, the desktop app's CLI installer links `~/.local/bin/seeagents` to the
   executable inside the installed app (usually `/Applications/SeeAgents.app/Contents/MacOS/SeeAgents`).
   Invoke that link directly from the shell to use CLI commands and stdio MCP.
   For the standalone server build from step 2, create the link with:

   ```bash
   mkdir -p "$HOME/.local/bin"
   ln -sf "$(pwd)/target/release/seeagents" "$HOME/.local/bin/seeagents"
   # If /opt/homebrew/bin exists and is writable, also symlink there so non-login shells find it immediately:
   [ -w /opt/homebrew/bin ] && ln -sf "$(pwd)/target/release/seeagents" /opt/homebrew/bin/seeagents || true
   ```

2. **Install the thin `seeagents` Skill into the user's agent(s):**
   ```bash
   # Claude Code
   mkdir -p "$HOME/.claude/skills/seeagents" && cp skills/seeagents/SKILL.md "$HOME/.claude/skills/seeagents/SKILL.md"
   # OpenAI Codex
   mkdir -p "$HOME/.codex/skills/seeagents" && cp skills/seeagents/SKILL.md "$HOME/.codex/skills/seeagents/SKILL.md"
   # Antigravity (if ~/.gemini/config/skills exists)
   [ -d "$HOME/.gemini/config/skills" ] && mkdir -p "$HOME/.gemini/config/skills/seeagents" && cp skills/seeagents/SKILL.md "$HOME/.gemini/config/skills/seeagents/SKILL.md" || true
   ```

3. **Verify instant in-chat CLI:**
   ```bash
   seeagents cook
   ```

4. *(Optional)* **Built-in stdio MCP Server** (for MCP-only clients like Claude Desktop):
   ```bash
   claude mcp add seeagents -- "$HOME/.local/bin/seeagents" --mcp
   ```
   Exposes `seeagents_cook_order`, `seeagents_status`, and `seeagents_refresh`.

## Cross-model delegation (`seeagents delegate`)
With `autoDelegate` on (the default) the app installs `skills/seeagents-delegate/SKILL.md` into
`~/.claude/skills` and `~/.codex/skills`, so Claude Code and Codex hand reviews and independent
subtasks to each other on their own:
```bash
seeagents delegate --cd "$PWD" "Review src/auth.rs for bugs. List real problems only."
```
`--to auto|codex|claude|agy`, `--write` (default read-only; `agy` cannot be held read-only and needs it), `--fresh`, `--max-chars N`, `--json`.
Only the capped final answer comes back; the sub-session is resumed per folder for 12 hours;
a delegated agent cannot delegate again. Also exposed as the MCP tool `seeagents_delegate`.

## Local API rules
- The API only answers on loopback and only to `Host: 127.0.0.1:<port>` / `localhost:<port>`.
- Every request that is not `GET` must carry the header `X-SeeAgents: 1` (the examples above do).
- Every `/api` request except `GET /api/health` must carry `Authorization: Bearer <token>`, the
  token being the content of `<data dir>/api-token` (mode 0600). The `seeagents` CLI and MCP
  server read it themselves; `seeagents open` signs the browser in with a one-time ticket.
- The port is 4747 unless it was taken at startup; the running port is recorded in
  `<data dir>/server.json` and reported by `GET /api/health` and `GET /api/meta`.
- Full route reference: `docs/API.md`.

## Security Rules for Agents
- Never read, print, or upload `~/Library/Application Support/seeagents/store.json`.
- Never ask users to paste raw API tokens or cookies into chat; always use the local discovery or OAuth endpoints above.
