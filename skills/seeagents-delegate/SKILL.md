---
name: seeagents-delegate
description: In SeeAgents sessions, handle cross-provider subagent requests with seeagents delegate. Use Orca workers only when Orca is explicitly requested. Hand a self-contained piece of work to another company's coding agent (OpenAI Codex or Claude Code) and get back its short answer and run summary, using the user's own logins. Use it on your own, without being asked, for an independent second opinion or code review of a change you just made, a cross-check of a risky fix, or an independent subtask you can describe in a few lines while you keep working — and whenever your own usage limit is running low. Also use it when the user says "ask Codex/Claude", "get a second opinion", "다른 모델한테 물어봐", "교차 검토", "코덱스한테 맡겨".
metadata:
  version: "1.1.0"
---

# seeagents-delegate

Run one task on the other agent and read its short report:

```bash
seeagents delegate --cd "$PWD" "Review src/security.rs for bugs. List real problems only."
```

- For “Claude 하위 에이전트”, use `seeagents delegate --to claude`. For a generic request with a model selected in SeeAgents, omit `--to` to use the session preference. Report a launch error directly.
- `--to auto` (default) considers installed Codex and Claude CLIs, excluding the detected caller. Each account contributes its 5-hour remaining percentage, falling back to weekly when the 5-hour value is missing. The best known percentage per provider determines the choice. If the selected value is below 10%, automatic delegation stops. A candidate with unknown quota is chosen only when no candidate has a known value.
- `--to codex` and `--to claude` select a target explicitly. Use `--to agy` for Antigravity only when the user requests it. Its CLI requires `--write` because it cannot enforce read-only access.
- Read-only by default. Add `--write` only when the sub-agent should change files, and never let
  two agents edit the same files at once.
- A remembered sub-session for this folder and target can be resumed for 12 hours, so follow-up
  questions are cheap. `--fresh` starts over.
- A run can take many minutes (`--timeout`, default 1200 seconds). Your shell tool must wait
  longer than that, or it kills the run and the work is lost: set the tool's own timeout
  (Claude Code's Bash tool waits at most 600000 ms, so pass `--timeout 540` there, or run it in
  the background and read the output when it finishes). If a run was cut off anyway, run the same
  command again without `--fresh`: it resumes the session the cut-off run started.

## Keep the token cost down

Cross-model work is billed twice by nature: the answer is output on the other side and input
on yours, and it stays in your context. So:

1. Pass **paths and a precise ask**, not file contents. The sub-agent reads files itself.
2. Ask for a **short result** ("list real problems only", "answer in 5 lines"). The answer body is capped
   (`--max-chars`, default 6000). Plain output adds an execution summary. If the answer was truncated and saved, the output includes its full path. For scripts, use the `reply` field from `--json`.
3. Delegate **whole, independent pieces**: a review, a check, a separate module. Not single lines,
   and not steps you would have to explain at length.
4. Do not delegate when you already know the answer, for trivial edits, or in a loop. A delegated
   agent cannot delegate again.

## When to use it without being asked

- After a non-trivial change: one independent review (`--to auto`), then fix what is real.
- When you are unsure between two approaches: ask for the other agent's view in a few lines.
- When the standalone `seeagents status` shows your account has about 15% or less of its 5-hour quota left, hand over the next independent subtask. The link the desktop app creates supports `delegate` but not `status`. To check windows with that installation, use the dashboard or the `seeagents_status` MCP tool.

Tell the user in one line what you delegated and to which agent.

If `seeagents` is not on PATH, open the SeeAgents desktop app with Settings → *Automatic cross-model delegation* on: it links `~/.local/bin/seeagents` when no `seeagents` command exists.
