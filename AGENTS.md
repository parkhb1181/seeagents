# Agent Setup Guide

Use these steps when a user asks you to install SeeAgents and connect their accounts. Run build commands from the repository root.

## 1. Check & Install Prerequisites

- Both builds require Rust (`cargo` and `rustc`). On macOS or Linux, install it if missing with `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y`, then source `$HOME/.cargo/env`.
- The desktop build uses Node.js and npm. Windows also needs MSVC build tools and WebView2. macOS needs the Xcode Command Line Tools.
- For the web server, build the UI with either npm or Bun.

## 2. Build & Launch

### Desktop app with tray icon (Windows and macOS)

```bash
npm ci && npm --prefix web ci
npm run tauri build        # installers in src-tauri/target/release/bundle/
```

Ask the user before running the installer. To run the app from source, use `npm run tauri dev`.

### Web server only

```bash
npm --prefix web ci && npm --prefix web run build
# Bun alternative for the preceding line: (cd web && bun install && bun run build)
cargo build --release
./target/release/seeagents
```

Keep the server running and use a second shell for the next steps.

## 3. Connect the User's Accounts

Use the running server's data directory. `SEEAGENTS_DATA_DIR` overrides the OS default. If the server was started with `--data-dir`, set `SEEAGENTS_DATA_DIR` to the same directory in the client shell. The Windows default is `%APPDATA%\seeagents`.

The Bash examples below use curl and Python 3 on macOS or Linux. This helper reads the recorded port, makes the server prove that it knows this user's token (without sending it) and passes the credential to curl through a file descriptor. Run the calls in the same shell.

```bash
seeagents_api() {
  local route=$1 dir=${SEEAGENTS_DATA_DIR:-} port base challenge
  shift
  if [[ -z $dir ]]; then
    case $(uname -s) in
      Darwin) dir="$HOME/Library/Application Support/seeagents" ;;
      Linux)  dir="${XDG_CONFIG_HOME:-$HOME/.config}/seeagents" ;;
      *) return 1 ;;
    esac
  fi
  port=$(python3 -c 'import json,sys; print(int(json.load(sys.stdin)["port"]))' < "$dir/server.json") || return 1
  base="http://127.0.0.1:$port"
  local -a http=(curl -q --noproxy '*' --fail --silent --show-error)
  challenge=$(python3 -c 'import secrets; print(secrets.token_hex(16))') || return 1
  "${http[@]}" "$base/api/health?challenge=$challenge" | python3 -c '
import hashlib, hmac, json, sys
token = open(sys.argv[1]).read().strip().encode()
port = int(sys.argv[2]).to_bytes(2, "big")
want = hashlib.sha256(b"\0".join([b"seeagents-server-proof", token, port, sys.argv[3].encode()])).hexdigest()
sys.exit(not hmac.compare_digest(str(json.load(sys.stdin).get("proof")), want))
' "$dir/api-token" "$port" "$challenge" || return 1
  "${http[@]}" -H @<(sed 's/^/Authorization: Bearer /' "$dir/api-token") \
    -H 'X-SeeAgents: 1' -H 'Content-Type: application/json' "$base/api/$route" "$@"
}
```

1. **Discover local Codex, Antigravity and Claude logins.** `include_keychain` enables OS credential lookup when the `credentialVault` setting allows it. macOS may ask the user to grant Keychain access.

   ```bash
   seeagents_api discover -d '{"include_keychain":true}' |
     python3 -c 'import json,sys; r=json.load(sys.stdin); print("Added", r["added"], "Updated", r["updated"])'
   ```

2. **Connect an extra account.** Choose `codex`, `antigravity` or `claude` and open the login in `firefox`, `chrome` or `default`. The app itself adds Claude accounts through Claude Code's own `claude auth login` (`POST /api/claude-login`) and reads Antigravity through the `agy` CLI; the OAuth routes below remain for scripts.

   ```bash
   SID=$(seeagents_api oauth/start -d '{"provider":"codex","label":"Codex #2"}' |
     python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
   seeagents_api "oauth/sessions/$SID/open" -d '{"browser":"firefox"}'
   ```

   After browser approval, check the session. `completed` means the account was connected. Poll again while `waiting` in a browser callback flow.

   ```bash
   seeagents_api "oauth/sessions/$SID" | python3 -c 'import json,sys; s=json.load(sys.stdin); print(s["provider"], s["workflow"], s["status"], "port 1455 unavailable" if (s.get("error") or "").startswith("Could not bind port 1455") else "")'
   ```

   Claude usually receives the callback on a one-off loopback port. When it reports `workflow: manual_code`, use Anthropic's `code#state`. A Codex session can report `failed` if port 1455 is busy. In that case use the **full callback URL** from the browser after approval. Antigravity uses its automatic Google callback. For either manual recovery, have the user enter the value at a hidden prompt in their own terminal and send it to the same session.

   ```bash
   python3 -c 'import getpass,json; print(json.dumps({"code":getpass.getpass("Code or full callback URL: ")}))' |
     seeagents_api "oauth/sessions/$SID/code" --data-binary @- -o /dev/null
   ```

3. **Refresh enabled accounts and inspect the connected account count.**

   ```bash
   seeagents_api refresh -X POST |
     python3 -c 'import json,sys; print("Connected accounts:", len(json.load(sys.stdin)["accounts"]))'
   ```

## 4. Connect `seeagents` Inside Chat

1. **Install the standalone CLI.** With `autoDelegate` on (Settings → *Automatic cross-model delegation*) and no `seeagents` command found, the desktop app links `~/.local/bin/seeagents` to its own executable (a copy on Windows). The desktop executable runs every CLI command (`cook`, `status`, `refresh`, `delegate`, `--mcp`, …), so that link is enough. Without the desktop app, build the root CLI and put it on `PATH` as follows.

   ```bash
   cargo build --release
   mkdir -p "$HOME/.local/bin"
   ln -sf "$PWD/target/release/seeagents" "$HOME/.local/bin/seeagents"
   export PATH="$HOME/.local/bin:$PATH"
   # If /opt/homebrew/bin exists and is writable, also expose the CLI there.
   [ -w /opt/homebrew/bin ] && ln -sf "$PWD/target/release/seeagents" /opt/homebrew/bin/seeagents || true
   ```

   On Windows, add the root `target\release` directory to `PATH` or call `target\release\seeagents.exe` directly.

2. **Install the quota skill for the user's agent(s).**

   ```bash
   # Claude Code
   mkdir -p "$HOME/.claude/skills/seeagents" && cp skills/seeagents/SKILL.md "$HOME/.claude/skills/seeagents/SKILL.md"
   # OpenAI Codex
   mkdir -p "$HOME/.codex/skills/seeagents" && cp skills/seeagents/SKILL.md "$HOME/.codex/skills/seeagents/SKILL.md"
   # Antigravity (if ~/.gemini/config/skills exists)
   [ -d "$HOME/.gemini/config/skills" ] && mkdir -p "$HOME/.gemini/config/skills/seeagents" && cp skills/seeagents/SKILL.md "$HOME/.gemini/config/skills/seeagents/SKILL.md" || true
   ```

3. **Verify the standalone CLI.**

   ```bash
   seeagents cook
   ```

4. **Optional stdio MCP server.** For example, register the standalone executable with Claude Code.

   ```bash
   claude mcp add seeagents -- "$PWD/target/release/seeagents" --mcp
   ```

   | MCP tool | Inputs and result |
   | --- | --- |
   | `seeagents_cook_order` | Optional `task` and `refresh`. Returns up to three ranked accounts. |
   | `seeagents_status` | Optional `refresh`. Returns the full account breakdown. |
   | `seeagents_refresh` | Requests a refresh, then returns the available Cook Order. A failed or timed-out refresh can still return a cached snapshot. |
   | `seeagents_delegate` | Required `task` and `cwd` (absolute folder). Optional `to` (`auto`, `codex`, `claude`, `agy`), `write` and `fresh`. `to:"agy"` requires `write:true`. Returns the answer with an execution summary. |

   The three quota handlers also accept `lang` (`en`, `ko`, `ja`, `zh-CN`, default `en`). Their advertised input schemas omit it, so schema-driven clients may hide it. The same refresh caveat applies to `refresh:true` on `seeagents_cook_order` and `seeagents_status`.

## Cross-model delegation (`seeagents delegate`)

With `autoDelegate` on (off by default; Settings → *Automatic cross-model delegation*), SeeAgents installs the delegation skill for existing `~/.claude` and `~/.codex` directories. From a SeeAgents checkout, for example, run this read-only review.

```bash
seeagents delegate --cd "$PWD" "Review src/security.rs for bugs. List real problems only."
```

Use `--to auto|codex|claude|agy`, `--write` (`agy` requires it), `--fresh`, `--max-chars N`, `--timeout SECS` or `--json`. A folder and target can reuse a remembered session for 12 hours. A delegated agent cannot delegate again. The character cap applies to the answer body. Plain text includes an execution summary and, when a truncated answer was saved, its path. For machine-readable output, take `reply` from `--json`.

## Local API rules

- The API accepts loopback requests to `Host: 127.0.0.1:<port>` or `localhost:<port>`. Methods other than `GET` and `HEAD` require `X-SeeAgents: 1`.
- Protected `/api` routes require `Authorization: Bearer <token>` from `<data dir>/api-token` (mode 0600 on Unix). The four exempt routes are `GET /api/health`, `GET /api/oauth/google/callback`, `POST /api/auth/exchange` (single-use browser ticket) and `GET /api/terminal/ws` (separate single-use terminal ticket).
- The preferred port defaults to 4747. The server records the bound port in `<data dir>/server.json`. `/api/health` and `/api/meta` also return it. The CLI and MCP resolve the data directory themselves. `seeagents open` requests a browser sign-in ticket.
- See the [full route reference](docs/API.md).

## Security Rules for Agents

- Never read, print or upload `<data dir>/store.json`.
- Keep API tokens, cookies, authorization codes and callback URLs out of chat. Use local discovery, browser login or the local recovery prompt above.
