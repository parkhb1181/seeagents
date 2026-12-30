# Changelog

All notable changes to SeeAgents are listed here. The format follows Keep a Changelog; versions follow SemVer.

## [Unreleased]

## [1.4.2] - 2026-12-30

### Added
- **Send again** on a message whose delivery was not confirmed, or that had failed before a restart. It takes the place of the old one, which had to be copied and discarded by hand.
- **Send again** under a turn that ended on an error, such as an expired login or an overloaded service.

## [1.4.1] - 2026-12-30

### Fixed
- A Claude session on an account chosen in **Account limits** no longer says its login expired while Claude Code in a terminal still works. When the chosen account is the one Claude Code is signed in to, the session uses that login directly, and Claude Code renews it.

## [1.4.0] - 2026-12-30

### Added
- The steps an agent works through are listed under the conversation: done, in progress and waiting. Claude, Codex and Antigravity sessions started in SeeAgents keep the list for work of two or more steps. A finished list folds to one line above your next message; for Codex only the list of the newest turn is kept.

### Changed
- Commands Claude ran are named by what Claude says they do. Open the row to see the command itself.

### Fixed
- A Claude session on an account chosen in **Account limits** no longer says its login expired after Claude Code renewed that login in a terminal. The next message goes out on the new login.

## [1.3.3] - 2026-12-29

### Added
- **Restart to update** at the bottom of the sidebar and in **Settings › Updates** once a new version is downloaded. It used to be only in the menu of the tray icon, which a full menu bar can push out of sight. It asks first when sessions or `!` commands are working or terminals are open, and so does the tray menu.

### Changed
- **Edit** on an earlier message puts it behind what you are writing instead of in its place.
- Opening another session no longer replaces a pane whose messages still wait to be sent; it opens beside it. Dropping one on such a pane, or picking one from its header, does the same.
- Links to `https://localhost` are not offered on a phone, which could not open them.

### Removed
- The ready-made Android app. It opened only one relay. Add the phone page to your home screen from the browser instead; `android/` still builds an app for your own relay.

### Fixed
- The same draft open in two windows is sent once: it goes from the other window as soon as it is sent. A draft that differs there stays.
- A command typed with **+ › Commands** and added to the queue gives back the draft it was typed over.
- Deleting the `/` that **+ › Commands** typed brings the draft back, and what you write next is saved.
- With private details hidden, email addresses are also hidden in pane titles, tabs, menus, search results, and ntfy and webhook notices.
- A message with command output and an attachment no longer stays "sending" in Codex and Antigravity.
- Handing over a long conversation keeps your first two requests.
- Two Codex questions with the same words can be answered separately.
- Rewind no longer branches from the wrong place when the same words were sent twice in one Codex turn, and goes on when the window closes meanwhile.
- A new session starts when the limit is reached but another session is idle, also while Codex waits for an answer or after the limit was lowered.
- Removing a worktree warns about edits in files and links marked `assume-unchanged` or `skip-worktree`.
- Files from `.worktreeinclude` are not copied into a branch that does not ignore them.
- Staging a deleted file whose name a folder took no longer stages the folder.
- **Resume here** uses the program set in Settings, or the installed one when that is gone.
- **Check for updates** in **Settings › Updates** looks for a new version also with automatic updates off.
- Quitting or updating during a rewind waits until its files are written.
- Antigravity bookmarks set from now on stay on their message when its log is rewritten.
- In a narrow window, dragging a pinned session in the list no longer changes the panes behind it.
- Several photos sent from a phone at once all arrive, and a push held back while you were at the computer is sent once you leave.
- Windows: **Show in folder** works for paths with spaces.
- Quitting no longer waits on an agent that does not answer, and on macOS ends worktree setup commands that still run.

## [1.3.2] - 2026-12-28

### Fixed
- **Resume here** in a session's terminal finds the command line tool that comes inside an app: Codex in its Windows app, `agy` in Gemini.app.
- Windows: a `codex.exe` that an interrupted update of the Codex app left incomplete is passed over, and the version before it is used.
- macOS: `agy` started with `!` in the message box or by a worktree setup command does not update itself inside Gemini.app either.
- An `agy` installed on its own keeps updating itself in a SeeAgents terminal. 1.3.1 had turned that off.
- Three messages no longer show backticks around a command.

## [1.3.1] - 2026-12-28

### Fixed
- Windows: the Codex that comes with the Codex app is found, so a session can start without installing the command line tool as well.
- macOS: `agy` started from SeeAgents no longer updates itself inside Gemini.app, which made macOS ask for the App Management permission again and again.

## [1.3.0] - 2026-12-28

### Highlights
- See and open the pull requests a session made, from its row in the list.
- Find any session on this computer and go on with it, whichever app it was started in.
- Voice input in the desktop app.
- Models are named with the version they run.
- Claude artifacts can stay on this computer, and be used in a session of another agent.

### Added
- A session row shows how many pull requests the session opened. Point at the number to see each one's title, state and size, and open it. The details come from your own GitHub CLI (`gh`) and are asked for only when the card opens.
- **Find a session** on the first screen and wherever no session is open: look through every Claude Code, Codex and Antigravity session on this computer, whichever app it was started in, and go on with it.
- **Settings › Privacy › Keep Claude artifacts on this computer**: Claude writes its pages to a file instead of publishing them to the claude.ai account. It used to come only with local session mode.
- **Artifacts**: use a file in a new session of Claude Code, Codex or Antigravity.
- **Voice input** works in the desktop app: the microphone starts macOS dictation or Windows voice typing in the message box. It is also in a new session and the temporary chat, and has a shortcut (⌘/Ctrl+Shift+D). Terminals may use the microphone too, for the voice mode of an agent.

### Changed
- The name in the app has rounder letters that go with its eyes, and looks the same on every system.
- In a browser, voice input keeps listening until you stop it, shows the words while you speak, and says why it failed.
- The first screen is a short table: agents, sessions, quota.
- The settings that local session mode decides stand under it and say so.
- A suggested next message stands faintly in the message box instead of in a bar above it. Tab fills it in.
- Models are named with the version they run: "Opus 5.6" instead of "Opus", also for the default, which used to say "Selected at runtime". Claude Code itself is asked what its names stand for, and older versions it offers can be picked.

### Fixed
- Tags such as `<command-args>` and `</pasted_content …>` no longer show in the chat. A slash command sent with arguments shows as it was typed.
- The model and effort lists no longer come up empty when several views ask for them while the app starts.
- A session on an older model version keeps it when it goes on with another account, unless that account's limit for the model is used up.
- A failed rewind no longer writes over a file someone saved in the meantime.
- A branch named `seeagents` no longer stops new worktrees.
- The space bar presses **Start** in a new session.
- A file still uploading in a new session is kept when you go to another session.
- Discarding a file asks again when another version of it was staged in the meantime.
- Windows: a file two agents spell differently (`C:\Repo`, `c:/repo`) is listed once, found with either slash, and counted when a rewind would reach another session's files.
- Windows: asking an agent for its models leaves no process behind, a CLI uses the `node.exe` installed beside it, and staged files are updated even when another program holds Git's index for a moment.

## [1.2.0] - 2026-12-28

### Highlights
- New look: neutral colours, fewer boxes, and a mark for each session state you can tell apart by shape.
- Accounts are a table in the order to use them, with every limit side by side.
- Settings › Labs holds features still being tested. Connecting a phone is there and off by default.
- A phone can no longer start or switch a session to a mode that runs without asking.
- The first screen helps when no agent is installed yet.

### Added
- **Settings › Labs** holds features still being tested. The phone connection is there and off by default; if you already use it, it stays on. Turning it off ends the connection and keeps the paired phones.
- Connect a phone directly to this computer from anywhere, without running a relay. Turn on **Connect directly to this computer** on the Phone page: Tailscale (free, on the computer only) gives it a public HTTPS address, and the phone just scans the QR. The page leads through installing Tailscale, signing in and allowing Funnel once, and shows the QR once the address really opens from the internet. Messages stay end-to-end encrypted, app notifications work, and the address closes when you turn it or phone access off, or quit SeeAgents.

### Changed
- New look: neutral colours, fewer boxes, and a mark for each session state you can tell apart by shape. Lime now means "waiting for you".
- Accounts are a table in the order to use them, with what is left of the 5-hour, weekly and per-model limits side by side.
- **Phone** is in the sidebar once you turn it on in Labs, and leads through three steps. On the phone, sessions that wait, failed or run come first, with their folder and status in words.
- A permission request from another session says so, and a session started in another app says why it can only be answered there.
- Phone access is marked as experimental, and the Phone page says what it needs: direct access, a relay you run yourself, or same-Wi-Fi access. The ready-made Android app only works with the author's own relay.
- **Usage** shows only what was used. What is left of each limit is on the accounts page.
- Advice on which account to use is in plain words, a login that expired says so in your language, and ntfy and webhook notices moved to Settings › Notifications.

### Fixed
- Handing a conversation to another agent no longer scrolls the pane under or over it to the top.
- The first screen says when no agent's command is installed and links to how to install one.
- The first screen says that no account is needed, puts opening a session first, and no longer calls the providers' undocumented quota API official.

### Security
- A phone can no longer switch a session, or start one, in a mode that runs without asking (Claude Bypass, Codex Never and Full access, Antigravity Skip permissions). Only the computer can.
- A session started from a phone names every permission setting. Codex no longer falls back to the sandbox in its own configuration there, which could be full access. The same goes for a session you continue or branch from a phone, unless you picked its mode in SeeAgents on the computer. A stricter setting in your own `~/.codex/config.toml` (read-only, untrusted) stays in force; a project's own configuration is not read for this.
- A Codex goal can be started or resumed only on the computer; a phone can see, pause and clear it.
- Strangers can no longer tie up the app through the phone address with many unfinished requests: connections, and the time a request may take to arrive, are limited.
- A public phone address is closed also when the app is out of file descriptors, and one left by an app that was killed is closed at the next start even with phone access off.
- Turning phone access off closes the connection even when that cannot be saved, and a start with the lab off does not reopen it.
- The QR says what a paired phone can do, including approving commands and starting sessions.
- The relay no longer links OpenSSL; it encrypts and signs push notices with the RustCrypto libraries.

## [1.1.0] - 2026-12-26

### Highlights
- Antigravity (Gemini) sessions join Claude Code and Codex, and panes go beyond four: up to eight on one display.
- Review Git changes in a pane: stage, discard, commit, push and open a pull request, with notes for the agent.
- Hand a conversation to another agent or account and keep the earlier messages in the chat.
- Rewind files to a point in the conversation, with a preview of what changes.
- Pair a phone to follow sessions and answer approvals.
- Search all conversations, schedule prompts, and see token use with an estimate at API prices.
- A turn that ended with an error now says so, with the reason, instead of looking finished.

### Added
- Settings › Privacy › Reset news turns off the requests to codex-reset.com and Reddit. Local session mode turns them off too.
- Open a dev server of the computer (`http://localhost:…`) on a paired phone. Allow its port for 1, 8 or 24 hours in the port menu of a session or in Settings › Phone, then tap the link in the chat on the phone. The phone must be in the same Tailscale network, or on the same Wi-Fi with that access allowed; the relay does not carry these pages.
- Codex and Claude can recover quota through a verified local login, and the account then shows that its own login needs reconnecting. Failed checks keep the last reading and its age, except for a limit that has reset since, which shows no data. Accounts of a provider switched off in Settings count nowhere until it is switched on again, and stay listed under Accounts, where the card says that the service is off. A refused login leaves Cook Order and quota totals at once, a temporary failure after 3 hours, and a local login whose app has not run for a while when its limit resets. Automatic delegation prefers an account with a current reading. Automatic delegation passes over a login that needs reconnecting only when it would run on it. Automatic handoff uses only the account chosen in Account limits, if there is one. Neither it nor “Continue on another account” picks the account the session just stopped on. One that hit its limit earlier in the chain can be used again once a newer check measures quota. Scripts can name either in `account` after such a check, even while the limit of a single model is used up. The new session keeps the model, effort and speed chosen for the old one, except a model whose own limit is used up on that account. The button and the setting say that it starts in plan mode when no permission mode was chosen. A continuation the limit banner had scheduled for the old session is then not sent and cannot be switched on again; the banner and Scheduled say why. “Run now” or a message in the old session still goes on there. Sessions run on the account chosen in Account limits even while it is not tracked.
- Claude profiles now show when Credential store access prevents SeeAgents from checking a Keychain login.
- Scripts can use `GET /api/search` with `refresh=false` to check an index update without requesting another one.
- Review shows the commit ID alongside the branch. Scripts can send both values from the diff when committing.
- A queued `/fork` stays with its first message. Copying an unconfirmed fork into an empty composer restores the fork choice.
- Where the browser supports Web Locks, only one tab at a time can start a session from the same draft.
- While Antigravity is sending a draft, you can queue an edit without sending the original twice, even after reopening the conversation.
- The desktop waits past the relay’s 10-second window between pushes to each phone, even after reconnecting. It groups pending approvals and sends them first. Up to three recent ordinary notices wait for the next free slot.
- Scheduled shows “Waiting for delivery” while a message is waiting to reach its session.
- The desktop terminal ticket identifies a running native CLI. Reopening the drawer reconnects or returns an unsent direct command to the message box if the CLI ended. Open again restarts the CLI and offers the command for you to send.
- Scripts can share or unshare a single conversation through `PATCH /api/settings` without replacing the phone list.
- Desktop chat previews up to four images from the session folder when an agent mentions their paths in a reply. An image that cannot be shown, on a phone for example, leaves its description or file name in the text.
- Reopen the last 10 pull requests you opened on desktop from the command palette. Search by number, repository or title.
- Chat shows the latest progress message for running Codex MCP tools and elapsed time for Claude tools that report it.
- Markdown exports include earlier agents’ turns after a handoff, also from a rewind or branch, show attachment names, and group answers, shell commands and web searches as in chat.
- Keep-awake also covers temporary chats and standalone CLI and MCP delegations.
- The composer shows where an open Codex conversation will queue messages and warns when another process can write to a conversation SeeAgents runs.
- Export a whole conversation as a Markdown file from the session menu.
- On macOS and Windows, you can keep the computer awake while SeeAgents runs agents and still let the display sleep.
- Choose Enter, Shift+Enter or Cmd/Ctrl+Enter to send messages in General settings.
- Review notes stay after a restart or a change of agent until they are put in a message.
- Handing a conversation to another agent shows the folder, branch and number of uncommitted files first.
- After a Claude turn, a likely next message is offered above the message box (Tab puts it in the box).
- `Ctrl`/`Cmd`+`Shift`+`J` also opens the next session waiting for an answer; the command palette lists it too.
- List prices and context windows for Claude Opus 5.6, Claude Sonnet 5.6 and GPT-6.3 Astra. Claude cache writes kept for an hour count at their own, higher price, and Codex cache writes are no longer counted as input as well.

### Changed
- The app comes with the licence texts of the software it is built with (`THIRD-PARTY-NOTICES.txt`).
- A new installation looks for logins on this computer only after you ask for it. The answer also says how many logins were found but could not be added, why, and what to do.
- Push shows the commit and the remote branch first, and pushes only that. Push and pull requests no longer wait until everything is committed: the question says that uncommitted changes stay on the computer. When the remote branch has commits you do not have, or the server or a hook refuses the push, a sentence says so. Below it is what they reported, line by line and with secrets hidden: the start and end of a long server message, the end of a hook’s output. After a pull request was merged or closed, Review offers another one once the branch has commits that are not in it.
- Every way to hand a conversation to another agent asks first and names the messages that go along.
- Subscription renewal and Codex reset forecast notifications each have a switch in Settings. The notice of a recovered 5-hour limit follows the limit reset switch, which is off by default, and is not sent for a reset already announced.
- Settings no longer shows the usage statistics switch, which could not be turned on. SeeAgents sends no usage statistics.

### Fixed
- When Git cannot write the earlier version of a file during a rewind, the changed files stay in place.
- New session starts with an agent that is installed, and says when the chosen one is not.
- On a phone, a permission request names its session, so two folders with the same name can be told apart.
- When a phone cannot be paired because no relay is set and Wi-Fi access is off, the phone page links to the setting.
- Launch at login works again after the app was moved: at its next start it writes the new path (on macOS from an Applications folder). An item turned off in Task Manager stays off.
- In Settings, Escape that cancels a conversion while typing Japanese or Chinese no longer closes the screen.
- A search result opens its conversation at the message that matched, also in a part from before a switch to another agent, and search says when more sessions match than the 40 it lists. If you scroll, type, send, use another pane or open Review or the changes while earlier parts are still loading, it stays where you are. When indexing finishes, search updates snippets and counts, removes stale results and adds new matches below the remaining results in their original order.
- The board is ready much sooner with many sessions, and a refresh reads only the logs that changed, also with thousands of recent sessions. What it kept of deleted logs is dropped. While nothing runs, waits or is on screen, the tray and notices have the board rebuilt every 10 seconds instead of 2, and still report a turn that began with your message and ended in between.
- On macOS, Claude sign-in stops waiting when Credential store access is off. Existing sessions can still resume in their original profile when the saved email matches. When the login of such a session expires, the conversation shows the command that signs in to that profile. For the account chosen in Account limits it names what renews or replaces that login: `/login`, the command of the profile it is read from, or the buttons in Accounts · limits. Signing in again to an account whose saved login was refused or has expired renews that account in place, with its name, settings and choice in Account limits.
- Review loads the changes again when a turn ends or you return to the window, and keeps your place, notes and commit message. A commit message, pull request text or note you are still writing, and a draft the agent is still answering, also stay when you close Review and open it again, and a commit or push that is still running then goes on showing there, with its result. Discarding a file acts only on the changes shown when you were asked; if the file changed since, also one whose content is not shown, nothing is discarded and Review says so. If the branch or commit changes meanwhile, Commit refreshes the changes without staging or committing anything. New files that are too large, too many or not text no longer hide tracked changes or the actions on single blocks, and a refused action says why.
- Commit staged no longer leaves the reverse of a formatter’s edits staged. Folder checks and updates after hooks include staged submodule changes even when Git hides them. Changes staged while hooks run are preserved.
- Email masking now covers desktop notifications, the tray recommendation, session and folder names, and refresh errors, including while settings load and until the tray has checked them again when it reopens.
- Open windows, the tray and paired phones follow settings changed in another window within about 15 seconds. Unsaved changes and a field being edited stay as they are.
- Notifications about limits, Banked Resets, renewals and Codex reset forecasts are in the app language.
- New sessions recover the saved folder and options with a late draft. Text and attachments recovered or edited during a send stay open as a draft. New session checks for changes from other tabs before creating a worktree and again before sending. The first message takes pasted, dropped and picked files, as later ones do. A session in a new worktree starts in the folder you chose, or says that this folder was never committed and starts at the top. A branch name made from the message gets a number when it is taken; for one you typed, the form says so. Sessions can be dropped on a New session pane or beside it; a pane with text, attachments or a worktree is never replaced by opening another session.
- Run now stays disabled while a scheduled message awaits delivery, even after the request returns.
- Returning from Settings reconnects the session drawer to its running CLI. Collapsing the drawer keeps the CLI running and returns unsent queued commands to the queue for retry or removal. × ends the CLI. The drawer’s shell also reconnects after its session moved to another folder. Up to 64 terminals can run at once, hidden ones included.
- On phones, New session reopens the draft for that desktop with its attachments, options and sending status. Choose a folder before sending if none was saved or the saved folder is unavailable. A computer can be removed from the phone’s list; that forgets it on this phone only and ends its notifications there, while the other computers keep theirs.
- Phone creation and history controls follow changes to Local session mode without a reload. If the phone detects this mode before sending a fork, it keeps the draft. If the desktop refuses a send, the outbox shows why and lets you retry the original message or fork, or copy it to the composer when an attachment is gone.
- Sharing a conversation with a phone in one window no longer undoes sharing changes made in another.
- Selecting a conversation in the sidebar brings its pane back into view even if it already has focus. The tray and the phone list leave out what the sidebar leaves out: archived sessions, hidden folders and the earlier parts of a conversation that was switched to another agent. Finished conversations stay unread until at least part of their focused pane is on screen. Desktop completion notifications follow the same rule.
- Reconnecting to the relay respects current sharing, privacy and notification settings and keeps the original notification time.
- Codex logins for different people in the same ChatGPT workspace now keep separate credentials, billing and quota. A login renewed while the disk is full stays in use and is saved once there is space.
- Overlapping quota checks and account searches keep the latest reading. Codex credit updates no longer make old percentages look current, and reconnecting clears limits Codex explicitly removed.
- Claude messages with shell output and attachments leave the queue. A message written during a Claude turn waits for the next one when another model, effort, speed or permission was chosen since, as with Codex, unless you tell it to join now. While Claude's background tasks, such as a build or a dev server, still run after a turn, such a message waits for them and says so; you can also end them and send it at once. Their session is not ended for being idle or to make room for another. When the folder of a session is gone, a refused message names it and says what helps. A branch, a session taken over from another app and one started by a schedule keep the model and effort they were started with, and a continuation scheduled in the limit banner runs with the model, effort and speed chosen for its session when it is sent, unless you set others for it in Scheduled. A message that was refused before it was sent says so instead of “delivery not confirmed”. Codex goes back to standard speed when you choose it, also in a session that was opened fast, and a turn in workspace-write keeps the network access and folders your Codex config allows, also when you switch to it later. Fork delivery warnings follow the message, queued Codex turns show their own result, and Usage rolls over at local midnight.
- A web address in a reply ends where full-width punctuation follows it, a word follows its host or port, as in `http://localhost:3000에서`, or a Korean particle ends the word after its path. Behind a path a Japanese particle such as `を` or a Chinese word such as `查看` ends it also when the sentence goes on. Marks of bold, italic or struck text that opened earlier on the line are not a part of it. An address in a link or in `<…>` is taken as written.
- `--help` after a `seeagents` command shows usage without running it. An unknown option, a value that cannot be read or a number of days outside 1 to 120 is named and ends the command with exit code 2 instead of being ignored. Long options also take `--name=value`.
- Failed quota refreshes show when the displayed values were last confirmed, or say when that time is unknown.
  The tray and the account list show the weekly limit, with its reset, once that one is used up, instead of what is left of five hours.
  If Codex OAuth authentication fails, SeeAgents can read usage from a CLI login with the same account ID and email.
- Removing a worktree asks again, and names them, when ignored files or folders exist only there; files that could not be
  read count too. It also asks again when the worktree has submodules, whose commits are lost with it.
- A draft or review note saved earlier is not written over when the app opened before it could read it.
- With a session open in two windows, a queued `/new` or `/fork` applies to the messages behind it whichever window sends them.
- A one-time schedule whose prompt may already have been received is not run again; relative folders are stored as
  absolute ones; a result that could not be saved is saved later.
- Moving a Codex session to the Trash stops when its turn could not be stopped. Queued messages lost with a closed
  Codex session, and follow-ups refused late, are reported.
- A handoff whose first message was never confirmed is checked against the transcript before the old session is closed.
- Cancelling a Claude sign-in never deletes a profile that has been used.
- Unsent drafts, queued messages, review notes and schedule edits are kept in more cases.
- Relay: replaced connections, unpaired phones and failed saves are handled; relay addresses are stored in one form.
- The app finds `claude`, `codex` and `agy` also where Node version managers (nvm, fnm, Volta, asdf, mise, pnpm) put them, and gives them the `node` they need. Adding a Claude account, too, uses the path set in Settings. When a CLI is not found, the message says where its path can be given.
- `serve` in the installed app finds the bundled web UI.
- A damaged `chat-recovery.sqlite3` no longer blocks sending and new sessions: it is kept as a copy and replaced, the app
  says so, and what may have been sent before is not sent a second time by itself.
- A queued message whose sending broke off is shown in the session a conversation was handed to, to send again or remove.
- The side-by-side diff gives the line numbers a narrow column.
- An account you removed is not added again by the background search for local logins.
- Schedules that could not be read are reported instead of shown as none. The limit banner says why a continuation it scheduled was not sent, and that the limit has reset once its time has passed.
- Deleting, turning off or changing a schedule also takes back its message that still waits behind a running turn.
- Saved chats and drafts stay readable when the API token is replaced.
- Phones limited to shared sessions stay limited when the settings file is lost.
- A commit is refused while a conflict that leaves no markers (`-merge`, binary, own merge drivers) is not staged.
- Messages another browser had queued are not sent to the new agent of a handoff without asking.
- An account whose last quota check failed is not picked by itself to continue a session.
- A scheduled message waiting behind a running Codex turn counts as run once Codex took it.
- When the settings cannot be read, paired phones see only shared sessions.
- Commit in Review is refused while files still have unresolved conflicts.
- A handoff also takes the unsent draft along; drafts and review notes that cannot be saved say so.
- Opening the phone page no longer turns phone access back on by itself; it asks first.
- Due schedules that cannot start because they cannot be saved are reported; one of an agent turned off in Settings no longer runs.
- A schedule that continues a session stays in that session's folder.
- Deleting the account sessions run on says so, goes back to the CLI's own login and removes the copies of its login; when it
  cannot be deleted yet, the reason is shown.
- A commit whose hook takes too long no longer leaves Git's lock files or everything staged.
- A commit or scheduled run goes on when the window that started it is closed.
- Deleting an account typed in by hand keeps the workspaces found under the same address.
- Handoff and Trash questions say everything that is passed on or deleted, and what becomes of the earlier part of a conversation that was switched to another agent. The app says when file checkpoints may still be in a repository it could not find within a few seconds.
- After a permission change that failed or was made on another device, the session shows what really holds.
- A conversation that is no longer shared disappears from the phone, with its saved copy.
- Limiting phones to shared sessions takes effect with the save, also when the request was cut off.
- Some unreadable schedules among readable ones are reported; a schedule deleted while it waits to start is not sent,
  also while Antigravity opens or through `codex exec`.
- A scheduled message no longer opens the provider's app or uses the clipboard when its CLI is missing.
- `/new` and `/fork` picked for a draft are still set after a restart or a handoff (with the permissions for `/new`, except in another provider), and a draft never joins a shell command.
- A handoff takes along only the queued messages its question named, not one added while it was open.
- Search finds messages typed while Claude was working; History shows the newest copy of a session. An archived Claude or Codex session whose log was deleted leaves the archive when you open it. When the log only cannot be reached, as on a drive that is not connected, the session stays and says so. The sidebar, History, the command palette, the add-tab menu and `project:` find folder names whose letters are stored decomposed, as macOS can do with Hangul.

## [1.0.0] - 2026-11-29

### Added
- Desktop app for Windows and macOS (Tauri): the backend runs inside the app, the main window remembers its
  size and position, and closing it keeps SeeAgents in the tray.
- Tray popover (left click) with the agents that need attention and per-account limits; right-click menu with
  Open, Settings and Quit, in the app language.
- Notifications when an agent needs input, fails or finishes (respecting the notification settings and quiet
  hours); clicking one opens that session.
- Launch at login, single instance, and signed automatic updates from GitHub Releases.
- Windows installers (NSIS `.exe`, `.msi`); macOS `.dmg`.
- Agent board: Claude Code / Codex sessions grouped by status (running, needs input, failed, stopped, done) with
  subagents, de-duplicated token estimates and per-subagent activity.
- Split workspace: open up to four sessions side by side by dragging them from the sidebar; a one-line subagent
  dock above each composer.
- Tray icon whose expression shows the most urgent session state.
- `SeeAgents --popover` toggles the tray popover from a shortcut or hotkey tool.
- Settings (language, theme, launch at login, thresholds, notifications, privacy, shortcuts, updates).
- Languages: Korean, English, Japanese, Simplified Chinese.
- Windows support for the backend (CLI discovery, process inspection, Claude desktop session index).

### Changed
- No top bar: the logo, collapse button, quota, Accounts and Settings live in the sidebar (head and foot), and the
  Single/Split switch is gone; one pane is a split of one.
- Dragging a session previews only the area it would take ("Open here" in the centre, "Split view" at either edge)
  and can insert a pane on the left as well as the right.
- Colours follow 60:30:10: warm neutrals, a soft sage frame, and lime only for small marks; the logo keeps the neon.
- UI copy in all four languages uses short, report-style labels instead of sentences.
- The SwiftUI macOS wrapper (`macos/`) is gone; the Tauri app replaces it on both platforms.
- Forked from nocap 1.1.2 (MIT); renamed to SeeAgents; new brand (two-eye mark, neon-lime accent).
- Secret redaction no longer masks ordinary prose; redacted values show a localized "hidden" marker.

### Fixed
- The agent board no longer stalls the UI while it rebuilds: it is served stale-while-revalidate
  and warmed at startup; a client disconnecting mid-build can no longer wedge later requests.
- An updated UI is no longer hidden behind a cached `index.html`.
- Machine turns that agents inject as "user" messages (task notifications, system reminders, slash-command
  wrappers) no longer appear as your own messages in a transcript.
- The tray's "needs input" mark and the done/failed faces stay legible at 16 px (100 % scale).

### Security
- Local API validates the Host header and requires `X-SeeAgents: 1` on state-changing requests.
- API responses are sent with `Cache-Control: no-store` so session content is never cached on disk.
