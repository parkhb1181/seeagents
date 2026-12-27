# SeeAgents phone protocol (v1)

How a paired phone talks to the desktop app, directly on the local network (LAN) or
through a relay on the internet. The same encrypted envelope is used on both paths, so
the relay only ever sees ciphertext and routing ids.

## Ids and keys

| Name | What | Where it lives |
| --- | --- | --- |
| `desktop_id` | `d_` + 32 hex chars, random, per SeeAgents install | desktop `remote.json`; in the QR; in relay URLs |
| `desktop_secret` | 32 random bytes, base64url | desktop `remote.json`; the relay keeps only `sha256` (first use registers it) |
| `pair_secret` | 32 random bytes, base64url, single use, 5 minutes | desktop memory; **only in the QR fragment** (never sent over the network) |
| `device_id` | `p_` + 32 hex chars | desktop `remote.json`; phone `localStorage` |
| `device_key` | 32 random bytes | desktop `remote.json` (file mode 0600); phone `localStorage` |

## Envelope

NaCl `secretbox` (XSalsa20-Poly1305), 24-byte random nonce, key = `device_key`.

```json
{ "n": "<base64url nonce>", "c": "<base64url ciphertext>" }
```

Plaintext is UTF-8 JSON.

- Request: `{ "ts": <unix ms>, "rid": "<random>", "method": "GET|POST", "path": "/api/...", "body": <json|null> }`
- Response: `{ "rid": "<same>", "status": <http status>, "body": <json|null> }`
- Event: `{ "ts": <unix ms>, "type": "board" | "notice" | "live", ... }`

The desktop rejects a request whose `ts` is more than 120 s away from its clock, or whose
`rid` it has seen in the last 10 minutes (replay). A request that opens with the device key
but whose `ts` is off by more than 120 s is not run; it is answered (sealed) with
`status: 400, body: { "error": "clock_skew", "now": <desktop unix ms> }` rather than an
outer 401, which means "unpaired".

## Pairing

The QR holds `<origin>/#p=<pair_secret>&d=<desktop_id>[&r=<relay origin>]`.

1. Phone computes `proof = base64url(sha256("seeagents-pair-proof" || pair_secret))` and
   `wrap = sha256("seeagents-pair-wrap" || pair_secret)` (32 bytes).
2. Phone sends `{ "proof": proof, "name": "<device name>" }` to the desktop
   (LAN: `POST /m/api/pair`; relay: `POST /v1/pair/<desktop_id>`).
3. Desktop checks `proof` (single use, 5 minutes; wrong tries are logged and do not end the offer), creates `device_id` and
   `device_key`, and answers `{ "device_id": ..., "box": { "n", "c" } }` where `box` is
   `secretbox({ "device_key": "<base64url>", "desktop_name": "<name>" }, key = wrap)`.

Someone who sees the pairing traffic sees a one-time proof and a box they cannot open:
`pair_secret` only travels optically, in the QR.

## LAN transport (desktop's phone listener, `http://<private ip>:<port>`)

**Opt-in** (`PUT /api/remote/lan {"allow": true}`, Settings → Phone; `lan_http` in `remote.json`
and `GET /api/remote`). The listener serves the web app over plain HTTP, so an active attacker on
the same network can replace that page and read the pairing secret from the QR fragment or the
device key it unwraps: the secretbox channel protects traffic only from passive observers.
New installs start with it off; a `remote.json` written before the switch that already had
LAN-paired phones keeps it on. With it off and no relay, pairing fails with `409 lan_http_off` and
no network listener is opened.

- `GET  /m/…` the web app (static files of `web/dist`).
- `POST /m/api/pair` pairing (above).
- `POST /m/api/rpc` body `{ "device": "<device_id>", "env": { n, c } }` → `{ "env": { n, c } }`.
- `GET  /m/api/events?device=<device_id>&n=<n>&c=<c>` server-sent events, each `data:` line is an
  envelope JSON. `n`/`c` are an envelope sealed with the device key holding
  `{ts, rid, purpose: "events"}` (same clock and replay rules as rpc; each proof opens one stream,
  so the phone reconnects with a new one). Open streams are capped at 3 per phone, 4 per peer
  address and 16 in total (`429`).

Every request must come from a private/link-local/loopback peer with `Host: <advertised ip:port>`;
non-GET requests carry `X-SeeAgents: 1`.

## Relay transport (`https://<relay>`)

The relay is a separate server, or runs inside the desktop app (**direct access**, `src/direct.rs`):
the app serves it on a loopback port for its own `desktop_id` only (another computer's WebSocket gets `403`; phone requests naming another id fail as for any computer that is not connected) and connects
to it there, while `tailscale funnel` in the foreground publishes that port as
`https://<computer>.<tailnet>.ts.net`. Phones see no difference; `<relay origin>` is that address. The
public port (443, 8443 or 10000, the first one no other serve setting uses) is kept from then on,
because phones store their key under the origin. A QR is made only once the app has opened the
address from the internet itself: it asks a public resolver (Cloudflare) for the name, since this
computer's own answers with the tailnet address, and requests `/healthz`.

Desktop side, one WebSocket: `GET /v1/desktop/<desktop_id>` with
`Authorization: Bearer <desktop_secret>`. The first successful connection for an id
registers `sha256(desktop_secret)`; later connections must match (401 otherwise). A new valid
connection replaces the old one. Text frames, JSON:

| Direction | Frame |
| --- | --- |
| relay → desktop | `{ "type": "rpc", "rid": "<relay id>", "device": "<device_id>", "env": {…} }` |
| desktop → relay | `{ "type": "rpc_reply", "rid": "<relay id>", "env": {…} }` |
| relay → desktop | `{ "type": "pair", "rid": "…", "proof": "…", "name": "…" }` |
| desktop → relay | `{ "type": "pair_reply", "rid": "…", "status": 200, "body": {…} }` |
| desktop → relay | `{ "type": "event", "device": "<device_id>", "env": {…} }` |
| desktop → relay | `{ "type": "push", "device": "<device_id>", "env": {…} }` |
| desktop → relay | `{ "type": "devices", "devices": [{ "id": "<device_id>", "auth": "<64 hex>" }, …] }` |
| both | `{ "type": "ping" }` / `{ "type": "pong" }` |

`devices` is the desktop's current list of paired devices (at most 256). For each device,
`auth = hex(sha256(token))` with `token = base64url_nopad(sha256("seeagents-relay-auth" || device_key))`;
the relay never sees `device_key` and stores only `auth`. A bare id string (the previous frame
format, accepted for one release) is a device without auth: every token for it is refused (401).
The desktop sends the list
right after connecting and again whenever the list changes — in particular **before** its
`pair_reply` for a new device, so the phone's first SSE / push subscription is accepted. The relay
binds devices to the desktop with it: rpc, SSE and push subscriptions are only accepted for
listed devices that present their token, a `push` frame only reaches the sender's own listed devices, and subscriptions of devices
that leave the list are dropped. The relay pings every 25 s and closes a socket silent for 75 s.

Phone side (HTTPS). `rpc` and `push` carry the device token in the header
`X-SeeAgents-Device-Token: <token>`; `events` carries it as `&token=<token>` (EventSource cannot set
headers; the relay never logs request URIs). The relay checks `sha256(token)` against the
announced `auth` for (desktop, device) in constant time, after the per-IP limit and before any
per-device limit, SSE slot or push-subscription write: a device not listed for that desktop gets
`404`, a missing or wrong token `401`; neither is forwarded to the desktop.

- `GET  /` … the same web app (static files).
- `POST /v1/pair/<desktop_id>` `{ proof, name }` → forwarded as `pair`; answers the desktop's `body` with its `status`.
- `POST /v1/rpc/<desktop_id>` `{ "device", "env" }` → forwarded as `rpc`; `200 { "env" }`, `401` bad token,
  `404` unknown device, `503` desktop offline, `504` no reply in 30 s.
- `GET  /v1/events/<desktop_id>?device=<device_id>&token=<token>` SSE of that device's `event`
  envelopes; `401` bad token, `404` if the device is not in that desktop's `devices` list.
- `GET  /v1/vapid` → `{ "public_key": "<base64url>" }`
- `POST /v1/push/<desktop_id>` `{ "device", "subscription": <PushSubscription JSON> }` → `204`; stores
  one subscription per (desktop, device), replacing an older one; a desktop `push` frame sends a
  Web Push with the sealed envelope (TTL 600, urgency high) to it; a missing or oversized
  envelope falls back to a generic notice. `404` if the device is not listed, `413` if the subscription
  JSON is over 4 KiB, `400` unless the endpoint is `https` on port 443 at `fcm.googleapis.com`,
  `*.push.apple.com`, `web.push.apple.com`, `updates.push.services.mozilla.com`,
  `*.notify.windows.com` or `*.wns.windows.com`. A 404/410 from the push service drops it.

Relay limits (`429` when exceeded, `400` for bad ids, `413` for big bodies):

- a body has 20 s to arrive (`408`), and one client IP may have 16 of them under way; requests with a
  body count against the client IP before it is received;
- 4096 connections at once (64 for the relay inside the app); further ones wait. A connection on which
  nothing moves for 150 s is closed;
- body ≤ 256 KiB; ids must match `^[dp]_[0-9a-f]{32}$`;
- rpc: 60/min per (desktop, device), counted only after the token checks out;
- rpc + pair + events + push-subscribe: 120/min per client IP (failed token checks count here);
- pair: 10 attempts/min per client IP (no per-desktop budget, so strangers cannot lock a desktop's
  pairing);
- new desktop registrations: 10/hour per client IP;
- SSE: 5 concurrent streams per (desktop, device), 10 per client IP.

The client IP is the TCP peer (IPv6 grouped by /64); `X-Forwarded-For` (last hop) is used only
with `--trust-proxy`. Every response carries `X-Content-Type-Options: nosniff`,
`Referrer-Policy: no-referrer`, `X-Frame-Options: DENY` and `Cross-Origin-Resource-Policy: same-origin`
(plus HSTS with `--hsts`); non-API responses (the web app) also carry a strict
`Content-Security-Policy` (`default-src 'none'`, `'self'` for scripts, styles, images, fonts,
connections, manifest and workers, `frame-ancestors 'none'`). No CORS headers.

The relay stores nothing but, per desktop, `sha256(desktop_secret)`, its `devices` list (ids and
`auth` hashes) and a
last-seen time (registrations not seen for 90 days are forgotten), and one push subscription per
(desktop, device).

## What a paired phone may call (allow-list)

`GET`: `/api/health`, `/api/meta`, `/api/board`, `/api/dashboard`, `/api/settings`, `/api/models`,
`/api/history` (also accepts POST for folder filters), `/api/commands`, `/api/approvals`, `/api/sessions/{provider}/{id}/events`,
`/api/sessions/{provider}/{id}/subagents/{agent}`, `/api/sessions/{provider}/{id}/diff`, `/api/permission-modes`,
`/api/sessions/{provider}/{id}/permission-mode`, `/api/sessions/{provider}/{id}/live`.
`GET /api/phone/board` bundles `/api/board` and `/api/approvals` into one read-only RPC
(with independent board status and approvals results). It accepts no query or arbitrary subroutes.
`GET /api/phone/previews` lists the dev servers opened to phones ([below](#dev-servers-on-a-phone-previews)).
Older desktops fall back to the two individual reads. Session transcript, subagent and diff reads accept `claude`, `codex` and `antigravity`.

`POST`: `/api/sessions/send` (no `cwd` from the phone: the desktop uses the board's),
`/api/sessions/stop`, `/api/approvals/{id}`, `/api/sessions/{provider}/{id}/permission-mode`
(a session on the board only), `/api/sessions/{provider}/{id}/compact` and
`/api/sessions/codex/{id}/goal` (a session on the board only; `set` and `resume` are refused with `403 goal_computer_only`), `/api/phone/approve` (single-use ticket only),
`/api/phone/previews/ticket` (only for a port already allowed on the computer),
`/api/sessions/new` (only an existing board folder, no shell prompts or worktrees),
and `/api/attachments` (message images only, server-chosen names). A paired phone can read a thumbnail at `GET /api/attachments/{name}/preview`.

A permission mode of level `danger` in `GET /api/permission-modes` (Claude `bypassPermissions`, Codex `never` and
`danger-full-access`, Antigravity `bypass`) is refused with `403 permission_computer_only`, for a new session too. A session
the computer already runs in one keeps it.

Never: shell commands, Trash, settings changes, account changes, OAuth, updates, quit,
windows, phone management, allowing a dev server.

Local session mode keeps phone access on but scopes it to the sessions shared with
`/phone` (`phoneSessions`). A route about another session answers
`403 {"error":"session_not_shared"}`; history, worktrees and new sessions are refused;
board, approvals, notices and the settings layout are cut to the shared sessions;
pushes and notice events carry only notices about them. Unsharing a session (or turning
the mode on) ends a live watch of it at once.

## Dev servers on a phone (previews)

A phone can open a dev server of the computer (`http://localhost:4801`) once the user allowed
its port on the computer, for 1, 8 or 24 hours. The relay carries no page: for each allowed
port the desktop opens an HTTP listener of its own at an address the phone reaches directly,
however the phone is paired.

| `kind` | Address | Peers |
| --- | --- | --- |
| `tailnet` | one in 100.64.0.0/10 or fd7a:115c:a1e0::/48 on Tailscale's interface | the same ranges |
| `lan` | that of the phone listener, only while `lan_http` is on | as for the phone listener |

Never loopback or all interfaces. The addresses are looked at again as for the phone listener.

1. The phone sends `POST /api/phone/previews/ticket` `{port}` over its sealed RPC. The ticket is
   32 random bytes, for this phone and port, once, for 60 seconds. Only its hash is kept.
2. It opens `http://<address>/__seeagents_open?ticket=…&to=<path>` in a new tab. The desktop spends
   the ticket, sets the cookie `seeagents_preview_<preview port>` (`HttpOnly; SameSite=Lax; Path=/`)
   and redirects to `to`, a path of this same origin. `Strict` would drop the cookie on that first
   navigation, which starts on another site.
3. Every request, WebSocket upgrades included, is checked: peer range, exact `Host`, no foreign
   `Origin`, cookie, phone still paired, phone access on, time not over, and that the port is not
   (or no longer) one of SeeAgents or an agent. Without a valid cookie there is only a static page.

The desktop connects to `127.0.0.1:<port>`, then `[::1]:<port>`, over plain HTTP; nothing in the
request changes that. `CONNECT`, `TRACE` and service worker scripts are refused, no redirect is
followed. The dev server sees `Host: localhost:<port>` and that origin in `Origin` and `Referer`, and
no cookie, header or ticket of SeeAgents. A `Location` to the same local port becomes a path.
Ending a preview, its time running out, removing the phone (its own connections) or turning phone
access off cuts open streams and WebSockets.

**Origins.** The web app keeps the device key in the browser's storage for its origin, so an origin
must never serve both the app and a page. Previews have the ports 48100–48199 to themselves. The
phone listener never takes one of them, and a preview never takes an address a paired phone
remembers. An earlier version did not note the port of a LAN phone. Where the system could have
given out one of these ports (Linux), no preview opens at that address until the phone connects
again or is removed.

**What this does not protect against**

- The page decides what it allows. A dev server that runs commands or shows secrets does so on the
  phone too.
- On the LAN the page, the ticket and the cookie travel unencrypted. Someone on that network can
  read and change them, and with the cookie open the page until the preview ends. Tailscale encrypts.
- Cookies belong to an address, not to a port. Another server at the same address that the phone's
  browser opens receives the preview's cookie and those of the page. Pages of two previews at one
  address are the same site to the browser and can read each other's cookies that are not `HttpOnly`.
- A link on another page can lead the phone's browser to a GET address of the preview.
- What the browser already loaded stays there after the preview has ended.
- A dev server that only speaks HTTPS, or that writes `http://localhost:<port>` into its pages, does
  not work fully. A firewall on the computer can block the ports.

## Phone live replies, notification rules and multiple computers

A paired phone starts or renews a live watch using the normal sealed RPC
`GET /api/sessions/{provider}/{id}/live` (Claude, Codex or Antigravity; session
must be on the board). The immediate reply includes `ok`, `ttl:45`, and the initial
`frame`; live
snapshots follow over the existing encrypted SSE event channel as
`{"type":"live","data":{"provider":"...","id":"...","snap":{...}},"ts":...}`.
The snapshot uses desktop live-feed redaction, including holding back an
unfinished word when masking is enabled. Long reply text is capped at 96 KiB
(`data.cut=true`); the transcript remains the source for the full reply.
Only the requesting device receives these frames. One watch per device is
renewed every 25 seconds while its pane is focused and visible (5 seconds if the event
channel is not ready), replaced on session switch, or expires after 45 seconds
(`?stop=1` also stops it). A lagged event stream or a relay desktop connection change
ends the stream so the phone reconnects and requests a current full snapshot.

On a phone, the workspace is a session list and one conversation rather than a
desktop grid. The list and latest transcript can paint from a size- and age-bounded,
pairing-scoped encrypted device cache (not approval or account data), then refresh.
The phone clears those snapshots when redaction is reported disabled, when the
pairing is replaced/forgotten, or when access is revoked.

Phone and external notifications apply the existing kind/away rules plus
`phoneNotify.quietHours` (default true; desktop local quiet hours) and
`phoneNotify.mutedProjects` (case-insensitive project folder names, default
empty). Muting suppresses pushes and external delivery, not notice history.

A relay push includes a sealed notice envelope. A single approval for an
explicitly recognized short Claude read-only tool can carry
`approval: {"id":"...","ticket":"..."}` inside the sealed notice. All shell
commands, edits, unknown tools, questions and grouped notices require opening
the application. The service worker can send a normal encrypted
`POST /api/phone/approve` with `{id, ticket, decision: "allow"|"deny"}`.
The ticket is random, single-use, bound to the phone and approval, and expires
after five minutes. The normal request timestamp, replay and allow-list
checks still apply; the existing approval handler consumes the pending request.
An unsuccessful or expired action opens the app instead. Notification action
support depends on the browser and OS.

A pairing response additionally includes an optional encrypted `desktop_name`.
The phone migrates its old single credential to a host list; scanning another
QR adds or replaces only that computer, and the top selector switches using
stored credentials. Each host has its own device ID and key, and the service
worker selects the matching key for each push and replies to that host, not
the currently displayed host. Multiple computers must use the same relay origin
(browser storage is origin-scoped; separate LAN origins remain separate).
Dictation uses the browser's Speech Recognition API when available; no
SeeAgents transcription endpoint or API key is used. The browser may use
its own speech recognition service.
