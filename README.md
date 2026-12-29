<p align="center"><img src="docs/images/logo.svg" width="88" alt=""></p>

<h1 align="center">SeeAgents</h1>

<p align="center">A desktop app for Claude Code, Codex and Antigravity sessions</p>

<p align="center"><a href="https://github.com/parkhb1181/seeagents/releases/latest"><strong>Download</strong></a> · <a href="docs/GUIDE.md">Guide</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="README.ko.md">한국어</a></p>

<p align="center">
  <a href="https://github.com/parkhb1181/seeagents/releases/latest"><img src="https://img.shields.io/github/v/release/parkhb1181/seeagents?label=release&color=B6FF00" alt="Latest release"></a>
  <a href="https://github.com/parkhb1181/seeagents/releases/latest"><img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-0969da" alt="macOS and Windows"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/built%20with-Tauri%202-24C8D8?logo=tauri&logoColor=white" alt="Built with Tauri 2"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2da44e" alt="MIT license"></a>
</p>

<p align="center">
  <a href="https://code.claude.com/docs/en/setup"><img src="web/src/assets/providers/claude.svg" width="20" height="20" align="top" alt=""></a> <b>Claude Code</b> &nbsp;&nbsp;&nbsp;
  <a href="https://developers.openai.com/codex/cli"><img src="web/src/assets/providers/openai.svg" width="20" height="20" align="top" alt=""></a> <b>Codex</b> &nbsp;&nbsp;&nbsp;
  <a href="https://antigravity.google/docs/getting-started/?tab=cli"><img src="web/src/assets/providers/gemini.svg" width="20" height="20" align="top" alt=""></a> <b>Antigravity</b>
</p>

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.webp"><img src="docs/images/hero-light.webp" alt="Three sessions side by side. Claude Code asks for permission to run a command, while Codex and Antigravity keep working." width="100%"></picture>
</p>

SeeAgents lists the Claude Code, Codex and Antigravity sessions on your computer, including ones you started in a terminal or another app. Sessions waiting for input are marked in the list. You can open several next to each other and keep working in them, or start new ones.

If a session is running in SeeAgents, you allow or deny its permission requests in its pane. For sessions running in a terminal, you normally answer there.

It runs the CLIs you have installed, with your own subscriptions. There is no SeeAgents account.

## Features

<table>
<tr>
<td width="38%" valign="middle">

### Reviewing changes

The diff opens in the session pane. You can write notes on lines and send them all to the agent as one message. You can also stage, commit and push from here. Creating a pull request needs <code>gh</code>.

</td>
<td width="62%">
<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/review-dark.webp"><img src="docs/images/review-light.webp" alt="A diff with a note under a changed line" width="100%"></picture>
</td>
</tr>
<tr>
<td width="38%" valign="middle">

### Handing off to another agent

Choose the agent in the model menu, or type <code>/handoff claude</code>. This starts a new session in the same folder and gives it parts of the conversation and the names of recently edited files.

</td>
<td width="62%">
<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/handoff-dark.webp"><img src="docs/images/handoff-light.webp" alt="The model menu in a Codex session, showing the agents you can switch to" width="100%"></picture>
</td>
</tr>
<tr>
<td width="38%" valign="middle">

### Account limits

If you have more than one account, this page shows how much of each limit is left and when it resets. The account to use first is at the top. SeeAgents also flags limits you may reach before they reset.

</td>
<td width="62%">
<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/accounts-dark.webp"><img src="docs/images/accounts-light.webp" alt="Accounts in the suggested order, with what is left of each limit" width="100%"></picture>
</td>
</tr>
</table>

Also included:

- Notifications when an agent needs input or fails (completion notifications are optional)
- A list of each session's subagents and what they are doing
- Rewinding Claude Code and Codex conversations, and restoring files from Git checkpoints
- Text search over past sessions
- A terminal in the session's folder
- A [CLI](docs/GUIDE.md#cli) and an MCP server for checking limits and giving tasks to another agent
- Access from a phone browser, still experimental ([setup](docs/GUIDE.md#phone-access))

The interface is available in English, Korean, Japanese and Simplified Chinese.

## Install

| | Download | Requirements |
| --- | --- | --- |
| **macOS** | [`.dmg`](https://github.com/parkhb1181/seeagents/releases/latest) | macOS 13 or later, Apple Silicon |
| **Windows** | [`-setup.exe` or `.msi`](https://github.com/parkhb1181/seeagents/releases/latest) | Windows 10 or 11, x64 |

Install at least one of these and sign in. You can read old sessions without installing a CLI.

| Agent | Command |
| --- | --- |
| <img src="web/src/assets/providers/claude.svg" width="16" height="16" align="top" alt=""> [Claude Code](https://code.claude.com/docs/en/setup) | `claude` |
| <img src="web/src/assets/providers/openai.svg" width="16" height="16" align="top" alt=""> [Codex](https://developers.openai.com/codex/cli) | `codex` |
| <img src="web/src/assets/providers/gemini.svg" width="16" height="16" align="top" alt=""> [Antigravity CLI](https://antigravity.google/docs/getting-started/?tab=cli) | `agy` |

<details>
<summary><strong>If you see a security warning on first launch</strong></summary>

<br>

The Windows installers are not code-signed yet, and the macOS app is not notarized.

- **macOS**: close the warning, open **System Settings → Privacy & Security**, scroll down and choose **Open Anyway**.
- **Windows**: choose **More info → Run anyway**.

Each [release](https://github.com/parkhb1181/seeagents/releases/latest) lists the SHA-256 of its installers. Updates are signed, and the app verifies the signature before installing.

</details>

Your sessions show up in the sidebar. To split the window, drag one to the edge of a pane.

## Privacy

SeeAgents reads the session logs on your computer. It collects no analytics, and sends a login token only to the provider that issued it. What it reads, stores and sends is written down in [PRIVACY.md](PRIVACY.md).

> [!NOTE]
> Connecting an account is optional. Once you connect one, SeeAgents also adds other accounts it finds on this computer for the providers you have turned on, except ones you removed. To read limits, it uses the undocumented APIs of the official apps, under the same client name. These can change without notice, and using them may go against a provider's terms.

## Development

You need stable Rust (1.85 or later) and Node.js 22, plus the Xcode command line tools on macOS, or the MSVC build tools and WebView2 on Windows. The backend is written in Rust, and the interface in React and TypeScript.

```sh
npm ci && npm --prefix web ci
npm run tauri dev      # run it
npm run tauri build    # make installers
```

`npm --prefix web run dev:mock` starts only the interface, with sample sessions. See the [guide](docs/GUIDE.md#tests) for tests and [API.md](docs/API.md) for the local API.

Bugs and feature requests go in [Issues](https://github.com/parkhb1181/seeagents/issues). For security problems, see [SECURITY.md](SECURITY.md).

## Code signing policy

Releases are built by GitHub Actions from a tagged commit, then reviewed and approved by the maintainer, [parkhb1181](https://github.com/parkhb1181). The Windows installers are not signed yet and the macOS app is not notarized. [Release process](docs/RELEASE.md)

## License

[MIT](LICENSE). SeeAgents is built on nocap and agent-board. See [NOTICE](NOTICE) for credits.

<sub>SeeAgents is not affiliated with Anthropic, OpenAI or Google. Product names and logos belong to their owners. Screenshots show demo data.</sub>
