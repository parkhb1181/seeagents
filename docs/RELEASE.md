# Releasing SeeAgents

The desktop app is the Tauri shell in `src-tauri/`. A release is a Git tag; GitHub Actions
(`.github/workflows/release.yml`) builds the installers on Windows and macOS, signs the update files and attaches
everything to a **draft** GitHub release. Installed apps look for updates at

```
https://github.com/parkhb1181/seeagents/releases/latest/download/latest.json
```

so an update reaches users only when the draft is published (and not marked as a pre-release).

## 1. One-time setup: the updater signing key

Every update is verified against a public key that is compiled into the app. Without a real key the app does not
check for updates at all, and the release workflow refuses to run.

1. Generate a key pair **outside the repository** and protect it with a password:

   ```bash
   npm ci
   npm run tauri signer generate -- -w ~/.tauri/seeagents-updater.key
   ```

   This writes the private key to `~/.tauri/seeagents-updater.key` and the public key to
   `~/.tauri/seeagents-updater.key.pub`.

2. Put the **public** key (the whole single line in the `.pub` file) into `src-tauri/tauri.conf.json`, replacing the
   placeholder:

   ```json
   "plugins": { "updater": { "pubkey": "REPLACE_WITH_TAURI_UPDATER_PUBLIC_KEY ..." } }
   ```

   Commit that change. The public key is not a secret.

3. Add the **private** key to the GitHub repository as Actions secrets
   (Settings → Secrets and variables → Actions):

   | Secret | Value |
   | --- | --- |
   | `TAURI_SIGNING_PRIVATE_KEY` | the full content of `seeagents-updater.key` |
   | `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | the password chosen in step 1 |

4. Keep an offline backup of the private key and its password. **Never commit the private key** (`*.key` is in
   `.gitignore`). If it is lost, already installed apps can no longer be updated automatically: users would have to
   install a new build by hand.

## 2. Cutting a release

1. Set the new version in all of these (they must agree):
   `Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `package.json`, `web/package.json`.
   Run `cargo check` in the root and in `src-tauri/` so both `Cargo.lock` files pick it up.
2. Move the notes in `CHANGELOG.md` under the new version and date.
3. Run the checks from section 5, commit, and merge to `main`.
4. Tag and push: `git tag v1.0.0 && git push origin v1.0.0`. The tag must be `v` + the version in
   `tauri.conf.json`; the workflow checks this.
5. Wait for the **Release** workflow. The draft release then contains:

   | File | Purpose |
   | --- | --- |
   | `SeeAgents_<version>_x64-setup.exe` (+ `.sig`) | Windows installer (NSIS, per-user, no admin rights); also the Windows update package |
   | `SeeAgents_<version>_x64_en-US.msi` (+ `.sig`) | Windows installer for managed deployment |
   | `SeeAgents_<version>_aarch64.dmg` | macOS disk image (Apple Silicon) |
   | `SeeAgents_aarch64.app.tar.gz` (+ `.sig`) | macOS update package |
   | `latest.json` | update manifest the installed apps read |

6. Attach the Android app to the draft as `seeagents-android.apk`. The phone page links to
   `releases/latest/download/seeagents-android.apk`, so a release without it breaks that link. When `android/`
   has not changed, take the file from the previous release:

   ```bash
   gh release download v<previous> -p seeagents-android.apk && gh release upload v<version> seeagents-android.apk
   ```

7. Install the draft's builds on a clean machine (checklist in section 5), then **publish** the draft.

To rebuild an existing tag, run the workflow by hand (Actions → Release → Run workflow) with the tag name.

## 3. How updates behave

- Checks run 30 seconds after launch and every 6 hours, only while *Settings → Updates → Update automatically*
  (`settings.updates.auto`) is on.
- A new version is downloaded and its signature verified in the background. The user gets one notification and the
  sidebar, *Settings → Updates* and the tray menu offer "Restart to update". Nothing is installed until they pick it.
  The window asks first when sessions it runs are working, because the restart stops them.
- On Windows the NSIS installer runs in passive mode and starts the new version; on macOS the app bundle is
  replaced and the app restarts. The embedded server is shut down cleanly first.

## 4. Code signing (optional, recommended before a public launch)

Unsigned builds work, but Windows SmartScreen and macOS Gatekeeper warn the user.

**Windows.** Either set `bundle.windows.certificateThumbprint` (certificate in the runner's store) together with
`digestAlgorithm` and `timestampUrl` in `src-tauri/tauri.conf.json`, or set `bundle.windows.signCommand` to a
custom signing tool (for example Azure Trusted Signing: `trusted-signing-cli -e <endpoint> -a <account> -c <profile> %1`)
and add its credentials as secrets in the workflow's `env`. Tauri signs the app binary and both installers.

**macOS.** Add these secrets and uncomment the matching lines in `.github/workflows/release.yml`:
`APPLE_CERTIFICATE` (base64 of the Developer ID Application `.p12`), `APPLE_CERTIFICATE_PASSWORD`,
`APPLE_SIGNING_IDENTITY`, and for notarization `APPLE_ID`, `APPLE_PASSWORD` (app-specific password) and
`APPLE_TEAM_ID`. Leave them commented out until the secrets exist: an empty certificate makes the build fail.

Code signing is separate from the updater signature in section 1; the updater signature is always required.

**Windows through SignPath Foundation (free for open source).** Apply at <https://signpath.org/apply>. Conditions
(<https://signpath.org/terms>): OSI license (MIT), no proprietary parts, already released, actively maintained,
MFA for every team member on SignPath and GitHub, manual approval of every signing request, and a
"Code signing policy" section on the project page (README — already there). After approval:

1. In SignPath, add the predefined **GitHub.com** trusted build system and link it to the project; create a
   signing policy and an artifact configuration whose root is `<zip-file>` containing `<authenticode-sign>` for
   `*-setup.exe` and `*.msi`. Add the API token as the `SIGNPATH_API_TOKEN` secret.
2. In the release workflow, after the Windows build: upload the two installers with `actions/upload-artifact@v4+`,
   run `signpath/github-action-submit-signing-request@v3` (`organization-id`, `project-slug`,
   `signing-policy-slug`, `github-artifact-id`, `wait-for-completion: true`, `output-artifact-directory`).
   SignPath only signs artifacts that a GitHub-hosted runner uploaded (origin verification).
3. **Re-sign for the updater.** Authenticode changes the installer bytes, so the `.sig` files from the build no
   longer match: run `npx tauri signer sign` (with `TAURI_SIGNING_PRIVATE_KEY` / `_PASSWORD`) on each signed
   installer, put the new signatures into `latest.json`, and upload the signed installers, `.sig` files and
   `latest.json` to the draft release (replacing the unsigned ones) before publishing it.
4. Add to the README's code signing policy: "Free code signing provided by [SignPath.io](https://about.signpath.io),
   certificate by [SignPath Foundation](https://signpath.org)".

SignPath does not document macOS signing for open-source projects; macOS still needs an Apple Developer ID.

## 5. Checks before tagging

```bash
cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings && cargo test
(cd web && npm run build && npx vitest run)
(cd src-tauri && cargo fmt -- --check && cargo clippy --all-targets -- -D warnings && cargo test)
npm run tauri build      # local installers, no updater files, no key needed
```

On Windows set `CARGO_TARGET_DIR` to a short path (for example `C:/t/seeagents`) if the checkout path is long.

Manual pass on the built app (Windows and macOS). Install it the way a user would (double-click the installer);
on Windows, an installer started from inside a packaged (MSIX) app — such as an AI desktop app's terminal —
is redirected into that app's private `Packages\…\LocalCache` folder and is not a real install.

1. **Start**: the main window opens on the workspace; `GET http://127.0.0.1:4747/api/health` answers (another
   port if 4747 was taken; see `server.json` in the data directory).
2. **Tray icon**: shows the face, or the remaining quota when that is chosen in Settings. Start an agent in a
   terminal, then let it ask for permission. The tooltip reads like
   "SeeAgents — 2 running · 1 needs input" in the app language. Check 100 %, 150 % and 200 % display scaling.
3. **Popover**: left click opens a 380×600 panel next to the tray icon, fully on screen (also with the taskbar on
   the left, the right or the top, and on a second monitor); clicking elsewhere hides it; clicking the icon again
   toggles it. A row opens that session in the main window; Settings and Quit work.
4. **Menu**: right click shows Open SeeAgents · Settings · Quit in the app language; change the language in
   Settings and reopen the menu.
5. **Notifications**: with the main window in the background, a session that needs input (and one that fails)
   raises a notification; clicking it opens that session. Turn on quiet hours covering the current time: no
   notification. Turn on "done" notifications: a session that is open in a pane of the focused window stays quiet.
6. **Close and quit**: closing the main window hides it (a one-off notification explains this the first time);
   Quit from the tray ends the process and removes `server.json`. No `SeeAgents` process is left behind.
7. **Single instance**: starting the app again brings the existing window forward; `SeeAgents.exe --popover`
   toggles the tray popover instead (useful when the icon sits in the hidden-icons flyout).
8. **Launch at login**: toggle it in Settings and check the login item (Windows: Task Manager → Startup apps;
   macOS: `~/Library/LaunchAgents`). After signing in again the app starts in the tray without a window.
9. **Window state**: move and resize the window, quit, start again: same place and size.
10. **Links**: a link in an agent's answer opens in the default browser, never inside the app window.
11. **Update** (needs two signed releases): install the older one, publish the newer one, wait for the
    notification, pick "Restart to update" at the bottom of the sidebar. Once more
    from the tray menu.

## 6. Where things are

| Path | What |
| --- | --- |
| `src-tauri/tauri.conf.json` | product name, identifier, bundle targets, installer options, updater endpoint and public key |
| `src-tauri/tauri.release.conf.json` | CI-only overlay that switches on the updater artifacts |
| `src-tauri/icons/` | `npm run icons` regenerates desktop, web and Android icons from the brand SVGs, plus the iOS App Store icon on macOS |
| `src-tauri/src/` | the shell: `main.rs` (startup, polling loop), `shell.rs` (windows, popover, quit), `tray.rs`, `face.rs` (tray mark), `watch.rs` (state changes), `notify.rs`, `updates.rs`, `strings.rs` |
| `src/desktop.rs` | what the shell uses from the backend |
