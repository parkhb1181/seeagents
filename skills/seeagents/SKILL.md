---
name: seeagents
description: Check multi-account AI quotas (OpenAI Codex, Claude, Antigravity), expiring Banked Resets in the user's local timezone, and the live Cook Order (#1 account to burn first) directly inside chat. Use whenever the user asks "what should I cook?", "which account should I use first?", "check my quotas / tokens / banked resets", or "어느 계정부터 쓸까?".
metadata:
  version: "1.0.0"
  bootstrap: "true"
---

# seeagents

Use the `seeagents` CLI for quota commands. Both the standalone build and the desktop executable (the link the desktop app creates for automatic delegation) run every command. If no `seeagents` command is on `PATH`, use the `seeagents_cook_order` MCP tool when registered, or the local API example below.

```bash
seeagents cook
seeagents cook --lang ko
seeagents cook --task coding
```

`cook` shows up to three ranked accounts. `--task` filters the Cook Order in `cook` and `refresh`. Available filters are `coding`, `agent`, `refactoring`, `reasoning` and `writing`.

- `seeagents status` shows every connected account's available quota windows and up to eight upcoming deadlines from the 14-day timeline. The Cook Order includes reset odds when available. Status always shows all accounts, even if `--task` is supplied.
- `seeagents refresh` requests a quota refresh, then prints the available Cook Order. A failed or timed-out refresh request can still produce a cached ranking. The `seeagents_refresh` MCP tool has the same behavior.
- All three commands accept `--lang en|ko|ja|zh-CN`. Japanese and Chinese use English labels around translated recommendations.
- `seeagents skill` prints the quota and dashboard quick guide. `seeagents --help` lists the standalone CLI commands.

### Query a running server without the standalone CLI

This Bash example uses curl and Python 3 on macOS or Linux. For a custom data directory, set `SEEAGENTS_DATA_DIR` to the directory the server uses. On Windows the default is `%APPDATA%\seeagents`. Read the port from `server.json` and check the server's proof (the `proof` that `/api/health?challenge=…` returns for a random challenge) before sending the authorization header to the same loopback address.

```bash
(
  set -e -o pipefail
  dir=${SEEAGENTS_DATA_DIR:-}
  if [[ -z $dir ]]; then
    case $(uname -s) in
      Darwin) dir="$HOME/Library/Application Support/seeagents" ;;
      Linux)  dir="${XDG_CONFIG_HOME:-$HOME/.config}/seeagents" ;;
      *) exit 1 ;;
    esac
  fi
  port=$(python3 -c 'import json,sys; print(int(json.load(sys.stdin)["port"]))' < "$dir/server.json")
  base="http://127.0.0.1:$port"
  http=(curl -q --noproxy '*' --fail --silent --show-error)
  challenge=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
  "${http[@]}" "$base/api/health?challenge=$challenge" | python3 -c '
import hashlib, hmac, json, sys
token = open(sys.argv[1]).read().strip().encode()
port = int(sys.argv[2]).to_bytes(2, "big")
want = hashlib.sha256(b"\0".join([b"seeagents-server-proof", token, port, sys.argv[3].encode()])).hexdigest()
sys.exit(not hmac.compare_digest(str(json.load(sys.stdin).get("proof")), want))
' "$dir/api-token" "$port" "$challenge"
  sed 's/^/Authorization: Bearer /' "$dir/api-token" | "${http[@]}" -H @- "$base/api/cook?lang=ko"
)
```
