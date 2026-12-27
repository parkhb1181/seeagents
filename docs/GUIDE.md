# Guide

[한국어](GUIDE.ko.md) · [README](../README.md)

## Splitting the window

Drag a session to the edge of an open pane. You can have 8 panes on one display, 12 on two and 16 on three or more. The grid button at the top right makes them all the same size.

Double-click a session's name or tab to rename it.

## The session list

- The pin beside a folder keeps it at the top. Right-click a folder to hide or archive it, and bring it back from **Hidden folders** or **Archive**.
- `codex exec` runs, and subagents whose parent session is unknown, are grouped in their folder under **Agent and CLI runs**.
- The robot at the bottom left lists the agents and subagents running now.
- If your session logs are in another folder, add it in Settings.

## Writing messages

- Type `/` to see the commands that session supports. `/handoff` isn't in that list; type it in full, as `/handoff codex`, `/handoff claude` or `/handoff gemini`.
- When Claude finishes, a likely next message appears above the box. Tab puts it in the box. Turn this off in **Settings → Sessions · agents**.
- The default models for new sessions and subagents are in the same place.

## Handing off a conversation

Before it starts, you see the folder, the branch and how many files are uncommitted. Earlier messages stay in the chat.

![Confirmation with the folder, branch and number of uncommitted files](brand/handoff.jpg)

## Reviewing changes

Open **Review Git changes** in a pane. Notes survive a restart or a change of agent until you put them in a message.

## Adding accounts

Add them under **Accounts**. Claude uses Claude Code's login and Codex a browser login. For Antigravity, sign in with `agy` in a terminal, then choose **Find logins on this computer**.

**Usage** counts tokens from the session logs on this computer. The cost is an estimate at API prices, not what you are billed.

## Local session mode

Stops external notifications and keeps sessions from opening in the providers' apps. A paired phone sees only the sessions you share by typing `/phone` in them; the phone connection itself stays on.

Your prompts still go to the company that runs the model, and its retention policy still applies.

## Phone access

Still being tested, so it is off. Turn on **Phone** in **Settings → Labs** and a **Phone** entry appears in the sidebar. Open it, follow the steps, and scan the QR that appears at the end. There are three ways to connect:

- **Tailscale** works from anywhere and is installed on the computer only. Sign in, allow Funnel once, and the computer gets an internet address. Anyone who knows the address can open the first page, but only a phone that scanned the QR sees your sessions. The address contains the computer's name and stays in public certificate logs. It closes when you quit SeeAgents.
- **A relay** works from anywhere. [Run your own](../relay/README.md) over HTTPS and enter its address in Settings. Messages are end-to-end encrypted, so the relay can't read them. There is no public relay.
- **The same Wi-Fi** is off by default. The page loads over plain HTTP, so use it only on a network you trust. App notifications don't work this way.

The APK on the releases page only opens the author's relay. With your own, add the page to your home screen from the browser.

A paired phone can read conversations, send messages, approve commands and start new sessions, so pair only your own. Letting an agent run without asking can only be turned on at the computer. A session you set that way in SeeAgents on the computer keeps running without asking when you continue it from the phone; one started in a terminal asks from then on, also on the computer, until you change its mode. If it is still open in another program, that program's mode applies. A Codex `/goal` can only be started on the computer. The protocol is described in [REMOTE-PROTOCOL.md](REMOTE-PROTOCOL.md).

Turning it off in Labs ends the connection at once. Paired phones stay in the list and work again when you turn it back on.

## CLI

`cargo build --release` puts it at `target/release/seeagents`.

```sh
seeagents status                 # limits for each account
seeagents cook                   # which account to use next
seeagents usage --days 7 --json  # tokens over the last week
```

## Tests

```sh
npm --prefix web test
cargo test --locked
npm --prefix web run build && cargo test --locked --manifest-path src-tauri/Cargo.toml
```

Installers end up in `src-tauri/target/release/bundle/`. Releases are built by GitHub Actions from a tagged commit; see [RELEASE.md](RELEASE.md).
