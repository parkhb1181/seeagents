---
name: seeagents
description: Check multi-account AI quotas (OpenAI Codex, Claude, Antigravity), expiring Banked Resets in the user's local timezone, and the live Cook Order (#1 account to burn first) directly inside chat. Use whenever the user asks "what should I cook?", "which account should I use first?", "check my quotas / tokens / banked resets", or "어느 계정부터 쓸까?".
metadata:
  version: "1.0.0"
  bootstrap: "true"
---

# seeagents

Run the CLI directly (zero MCP overhead — instant local answer in the user's timezone):

```bash
seeagents cook
# Or in Korean:
seeagents cook --lang ko
```

Or filter by task (`coding`, `agent`, `refactoring`, `reasoning`, `writing`):

```bash
seeagents cook --task coding
```

Other commands:
- `seeagents status [--lang ko|en]` — full quota breakdown across every connected account + 14-day local-TZ deadline agenda + `codex-reset.com` odds
- `seeagents refresh [--lang ko|en]` — force-sync live provider quotas first, then print updated Cook Order
- `seeagents skill` — print the full CLI usage guide matching the installed version

If `seeagents` is not on `PATH` yet, query the local daemon directly:
```bash
# The API token is this user's <data dir>/api-token (macOS path shown; Linux: ~/.config/seeagents).
AUTH="Authorization: Bearer $(cat "$HOME/Library/Application Support/seeagents/api-token")"
curl -s -H "$AUTH" "http://127.0.0.1:4747/api/cook"
# Korean:
curl -s -H "$AUTH" "http://127.0.0.1:4747/api/cook?lang=ko"
```
