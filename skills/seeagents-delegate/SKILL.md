---
name: seeagents-delegate
description: Hand a self-contained piece of work to another company's coding agent (OpenAI Codex or Claude Code) and get back only its short answer, using the user's own logins. Use it on your own, without being asked, for an independent second opinion or code review of a change you just made, a cross-check of a risky fix, or an independent subtask you can describe in a few lines while you keep working — and whenever your own usage limit is running low. Also use it when the user says "ask Codex/Claude", "get a second opinion", "다른 모델한테 물어봐", "교차 검토", "코덱스한테 맡겨".
metadata:
  version: "1.0.0"
---

# seeagents-delegate

Run one task on the other agent and read its short report:

```bash
seeagents delegate --cd "$PWD" "Review the diff in src/auth.rs for bugs. List real problems only."
```

- `--to auto` (default) picks the other company's agent that has the most 5-hour quota left;
  `--to codex` / `--to claude` force one. (`--to agy` runs Antigravity, but only when the user asks
  for it: Google does not support wrapping its CLI on consumer plans. Its CLI cannot be held to
  read-only, so it also needs `--write`.)
- Read-only by default. Add `--write` only when the sub-agent should change files, and never let
  two agents edit the same files at once.
- The sub-agent's session for this folder is resumed automatically for 12 hours, so follow-up
  questions are cheap. `--fresh` starts over.

## Keep the token cost down

Cross-model work is billed twice by nature: the answer is output on the other side and input
on yours, and it stays in your context. So:

1. Pass **paths and a precise ask**, not file contents. The sub-agent reads files itself.
2. Ask for a **short result** ("list real problems only", "answer in 5 lines"). Answers are capped
   (`--max-chars`, default 6000); the full text is saved to a file whose path is printed.
3. Delegate **whole, independent pieces**: a review, a check, a separate module. Not single lines,
   and not steps you would have to explain at length.
4. Do not delegate when you already know the answer, for trivial edits, or in a loop. A delegated
   agent cannot delegate again.

## When to use it without being asked

- After a non-trivial change: one independent review (`--to auto`), then fix what is real.
- When you are unsure between two approaches: ask for the other agent's view in a few lines.
- When `seeagents cook` shows your own provider below about 15% of its 5-hour limit: hand the
  next independent subtask over instead of stopping.

Tell the user in one line what you delegated and to which agent.

If `seeagents` is not on PATH, the SeeAgents app can install it (Settings → Set up agents).
