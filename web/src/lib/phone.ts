/**
 * Phone side of the SeeAgents phone protocol (docs/REMOTE-PROTOCOL.md).
 *
 * The same web app runs on a paired phone. There it has no `/api`: every request is
 * sealed with this phone's key (NaCl secretbox, via tweetnacl — `crypto.subtle` is not
 * available on a plain-http LAN page) and sent to the desktop either directly on the
 * local network (`/m/api/rpc`) or through the relay (`/v1/rpc/<desktop>`).
 */
import nacl from 'tweetnacl';
import { isLiveSnapshot, type LiveSnapshot } from './live';
import { sha256 } from '@noble/hashes/sha256';

const STORE = 'seeagents.phone';
const HOSTS = 'seeagents.phone.hosts';

export interface PhoneCreds {
  desktop: string;
  device: string;
  /** base64url device key */
  key: string;
  /** `lan` (same origin) or a relay origin (`https://…`). */
  via: 'lan' | string;
  name: string;
  desktopName?: string;
}

const enc = new TextEncoder();
const dec = new TextDecoder();

export function b64(bytes: Uint8Array): string {
  let s = '';
  for (let i = 0; i < bytes.length; i += 8192) s += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function unb64(text: string): Uint8Array {
  const s = text.replace(/-/g, '+').replace(/_/g, '/');
  const bin = atob(s + '='.repeat((4 - (s.length % 4)) % 4));
  return Uint8Array.from(bin, (c) => c.charCodeAt(0));
}

export interface Envelope {
  n: string;
  c: string;
}

export function seal(key: Uint8Array, value: unknown): Envelope {
  const nonce = nacl.randomBytes(24);
  const box = nacl.secretbox(enc.encode(JSON.stringify(value)), nonce, key);
  return { n: b64(nonce), c: b64(box) };
}

export function open<T>(key: Uint8Array, env: Envelope): T | null {
  try {
    const plain = nacl.secretbox.open(unb64(env.c), unb64(env.n), key);
    return plain ? (JSON.parse(dec.decode(plain)) as T) : null;
  } catch {
    return null;
  }
}

function tagged(tag: string, secret: Uint8Array): Uint8Array {
  const buf = new Uint8Array(tag.length + secret.length);
  buf.set(enc.encode(tag), 0);
  buf.set(secret, tag.length);
  return sha256(buf);
}

export const pairProof = (secret: Uint8Array) => b64(tagged('seeagents-pair-proof', secret));
/** Shown to the relay to prove this phone holds its key (the relay keeps only a hash). */
export const relayToken = (key: Uint8Array) => b64(tagged('seeagents-relay-auth', key));
export const pairWrap = (secret: Uint8Array) => tagged('seeagents-pair-wrap', secret);

/** Is this page running on a phone (served by the LAN listener or the relay)? */
export function isPhoneOrigin(): boolean {
  if (typeof location === 'undefined') return false;
  const h = location.hostname;
  // The desktop UI is served on 127.0.0.1 (or inside the app shell).
  if (h === '127.0.0.1' || h === '[::1]' || h === '' || location.protocol === 'tauri:') return false;
  // `localhost` is the dev server, unless this page holds (or is receiving) a pairing:
  // a relay run on this computer for testing.
  if (h === 'localhost') return loadCreds() !== null || pairingFromHash(location.hash) !== null;
  return true;
}

export interface PhoneHosts {
  active: string | null;
  hosts: PhoneCreds[];
}

export function readHosts(storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> = localStorage): PhoneHosts {
  try {
    const raw = storage.getItem(HOSTS);
    if (raw) {
      const parsed = JSON.parse(raw) as PhoneHosts;
      if (Array.isArray(parsed.hosts)) return parsed;
    }
    const old = JSON.parse(storage.getItem(STORE) ?? 'null') as PhoneCreds | null;
    const state = old?.device && old.key && old.desktop
      ? { active: old.desktop, hosts: [old] }
      : { active: null, hosts: [] };
    storage.setItem(HOSTS, JSON.stringify(state));
    storage.removeItem(STORE);
    return state;
  } catch {
    return { active: null, hosts: [] };
  }
}

// Pin the host for this page's lifetime. Switching in another tab must never
// silently redirect a message from the session currently displayed here.
let pageCreds: PhoneCreds | null | undefined;
export function loadCreds(): PhoneCreds | null {
  if (pageCreds !== undefined) return pageCreds;
  if (typeof localStorage === 'undefined') return null;
  const state = readHosts();
  return (pageCreds = state.hosts.find((c) => c.desktop === state.active) ?? null);
}

/** A notification tap chooses an already paired computer before any app requests. */
export function selectNotificationHost() {
  if (!isPhoneOrigin()) return;
  const url = new URL(location.href);
  const desktop = url.searchParams.get('phoneHost');
  if (!desktop) return;
  const state = readHosts();
  if (state.hosts.some((h) => h.desktop === desktop)) {
    localStorage.setItem(HOSTS, JSON.stringify({ ...state, active: desktop }));
    pageCreds = undefined;
  } else {
    // Never open a notice's session on a different computer.
    url.hash = '';
  }
  url.searchParams.delete('phoneHost');
  history.replaceState(null, '', url);
}

/** Scope local session/layout preferences and notice cursors to the current computer. */
export function phoneStorageKey(base: string): string {
  const desktop = loadCreds()?.desktop;
  if (!desktop) return base;
  const scoped = `${base}.${desktop}`;
  const old = localStorage.getItem(base);
  if (old !== null) {
    if (localStorage.getItem(scoped) === null) localStorage.setItem(scoped, old);
    localStorage.removeItem(base);
  }
  return scoped;
}

export function phoneSnapshotKey(creds: PhoneCreds, slot: 'board' | 'chat') {
  return `seeagents.phone.snapshot.v1.${creds.desktop}.${creds.device}.${slot}`;
}

export function clearPhoneSnapshots(creds = loadCreds()) {
  if (!creds) return;
  try {
    for (const slot of ['board', 'chat'] as const) localStorage.removeItem(phoneSnapshotKey(creds, slot));
  } catch { /* optional cache */ }
}

export function hostLabel(c: PhoneCreds): string {
  return c.desktopName || c.desktop.slice(-8);
}

export function withHost(state: PhoneHosts, c: PhoneCreds): PhoneHosts {
  return { active: c.desktop, hosts: [...state.hosts.filter((h) => h.desktop !== c.desktop), c] };
}

async function saveHosts(state: PhoneHosts) {
  localStorage.setItem(HOSTS, JSON.stringify(state));
  await workerHosts(state.hosts);
}

export async function switchHost(desktop: string) {
  const state = readHosts();
  if (state.hosts.some((c) => c.desktop === desktop)) await saveHosts({ ...state, active: desktop });
}

export async function forgetCreds() {
  const state = readHosts();
  // Another tab may have paired this computer again: that pairing is a new device.
  const old = loadCreds();
  const hosts = state.hosts.filter((h) => h.desktop !== old?.desktop || h.device !== old.device);
  await writeWorkerHosts(hosts);
  clearPhoneSnapshots();
  const active = hosts.some((h) => h.desktop === state.active) ? state.active : hosts[0]?.desktop ?? null;
  localStorage.setItem(HOSTS, JSON.stringify({ active, hosts }));
  pageCreds = null;
  keyCache = null;
  // Over the local network its notices end with the connection.
  if (old && old.via !== 'lan') await endPush();
}

/**
 * The relay sends to the subscription of this phone until the computer removes the phone,
 * so the subscription itself ends here. The computers that stay get a new one when the app
 * opens next (`enablePush`). Best effort: without it the computer is forgotten all the same.
 */
async function endPush() {
  const end = async () => {
    // One being registered would come back.
    await pushInflight?.catch(() => {});
    const reg = await navigator.serviceWorker?.getRegistration();
    await (await reg?.pushManager?.getSubscription())?.unsubscribe();
  };
  await Promise.race([end().catch(() => {}), new Promise((done) => setTimeout(done, 5000))]);
}

/** Give the service worker the host list, never just the currently selected key. */
export function workerHosts(hosts: PhoneCreds[]): Promise<void> {
  // Push is optional during pairing and ordinary page loads.
  return writeWorkerHosts(hosts).catch(() => {});
}

function writeWorkerHosts(hosts: PhoneCreds[]): Promise<void> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open('seeagents', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('kv');
    req.onerror = () => reject(req.error);
    req.onsuccess = () => {
      const db = req.result;
      try {
        const tx = db.transaction('kv', 'readwrite');
        tx.oncomplete = () => { db.close(); resolve(); };
        tx.onabort = () => { db.close(); reject(tx.error ?? new Error('phone_storage_aborted')); };
        tx.objectStore('kv').put(hosts, 'phone_hosts');
        tx.objectStore('kv').delete('device_key');
      } catch (error) {
        db.close();
        reject(error);
      }
    };
  });
}

/** Store only the resolved UI language for push notices when no app window is open. */
export function workerLanguage(lang: string): Promise<void> {
  return new Promise((resolve) => {
    if (typeof indexedDB === 'undefined') return resolve();
    const req = indexedDB.open('seeagents', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('kv');
    req.onerror = () => resolve();
    req.onsuccess = () => {
      const db = req.result;
      const tx = db.transaction('kv', 'readwrite');
      tx.objectStore('kv').put(lang, 'phone_language');
      tx.oncomplete = tx.onerror = tx.onabort = () => { db.close(); resolve(); };
    };
  });
}

/** Phone mode: on a phone origin with a pairing. */
/** Where the Android app is published (a GitHub release asset of this repository). */
/** The only relay the ready-made app opens (`relayHost` in android/gradle.properties). */
export const APK_HOST = 'relay.fcdetox.com';
export const APK_URL = 'https://github.com/parkhb1181/seeagents/releases/latest/download/seeagents-android.apk';
/** Whether the ready-made app can use this pairing code: one through its own relay, not the local network. */
export const opensInApk = (offer: { via: string; url: string } | null | undefined): boolean =>
  offer?.via === 'relay' && URL.canParse(offer.url) && new URL(offer.url).host === APK_HOST;

export const phoneMode = (): boolean => isPhoneOrigin() && loadCreds() !== null;

/** The `#p=…&d=…&r=…` part of a pairing QR, when this page was opened from one. */
export function pairingFromHash(
  hash: string,
  origin: string = typeof location === 'undefined' ? '' : location.origin,
): { secret: Uint8Array; desktop: string; relay: string | null } | null {
  const params = new URLSearchParams(hash.replace(/^#\/?\??/, ''));
  const p = params.get('p');
  const d = params.get('d');
  if (!p || !d || !/^d_[0-9a-f]{32}$/.test(d)) return null;
  try {
    const secret = unb64(p);
    if (secret.length !== 32) return null;
    const r = params.get('r');
    if (!r) return { secret, desktop: d, relay: null };
    // The relay must be the server this page came from: a link can never send the
    // phone's key to some other relay. https only (plus http://localhost for testing).
    const relay = r.replace(/\/$/, '');
    const schemeOk = /^https:\/\//.test(relay) || /^http:\/\/localhost(:\d+)?$/.test(relay);
    return schemeOk && relay === origin ? { secret, desktop: d, relay } : null;
  } catch {
    return null;
  }
}

function guessName(): string {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return 'iPhone';
  if (/iPad/.test(ua)) return 'iPad';
  if (/Android/.test(ua)) return 'Android';
  return 'Phone';
}

/** Trade the QR's secret for this phone's key. Throws with a user-facing reason. */
export async function pair(secret: Uint8Array, desktop: string, relay: string | null): Promise<PhoneCreds> {
  const name = guessName();
  const url = relay ? `${relay}/v1/pair/${desktop}` : '/m/api/pair';
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-SeeAgents': '1' },
    body: JSON.stringify({ proof: pairProof(secret), name }),
  });
  const body = (await res.json().catch(() => ({}))) as { device_id?: string; box?: Envelope; error?: string };
  if (!res.ok || !body.device_id || !body.box) throw new Error(body.error ?? `HTTP ${res.status}`);
  const inner = open<{ device_key: string; desktop_name?: string }>(pairWrap(secret), body.box);
  if (!inner) throw new Error('bad_pairing_answer');
  const creds: PhoneCreds = { desktop, device: body.device_id, key: inner.device_key, via: relay ?? 'lan', name, desktopName: inner.desktop_name };
  const hosts = readHosts();
  await saveHosts(withHost(hosts, creds));
  const replaced = hosts.hosts.find(h => h.desktop === desktop);
  if (replaced) clearPhoneSnapshots(replaced);
  return creds;
}

let keyCache: { raw: string; key: Uint8Array } | null = null;
function keyOf(creds: PhoneCreds): Uint8Array {
  if (keyCache?.raw !== creds.key) keyCache = { raw: creds.key, key: unb64(creds.key) };
  return keyCache.key;
}

function relayHeaders(c: PhoneCreds, key: Uint8Array): Record<string, string> {
  const h: Record<string, string> = { 'Content-Type': 'application/json', 'X-SeeAgents': '1' };
  if (c.via !== 'lan') h['X-SeeAgents-Device-Token'] = relayToken(key);
  return h;
}

function rpcUrl(c: PhoneCreds): string {
  return c.via === 'lan' ? '/m/api/rpc' : `${c.via}/v1/rpc/${c.desktop}`;
}

export class PhoneError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

/** One sealed request to the desktop; resolves with `{ status, body }`. */
export async function phoneRequest(method: string, path: string, body?: unknown, signal?: AbortSignal, rid = b64(nacl.randomBytes(12))): Promise<{ status: number; body: unknown }> {
  const creds = loadCreds();
  if (!creds) throw new PhoneError(401, 'unpaired');
  const key = keyOf(creds);
  const env = seal(key, { ts: Date.now(), rid, method, path, body: body ?? null });
  let res: Response;
  try {
    res = await fetch(rpcUrl(creds), {
      method: 'POST',
      signal,
      headers: relayHeaders(creds, key),
      body: JSON.stringify({ device: creds.device, env }),
    });
  } catch (e) {
    throw new PhoneError(0, e instanceof Error ? e.message : 'network error');
  }
  if (res.status === 401) throw new PhoneError(401, 'unpaired');
  const outer = (await res.json().catch(() => ({}))) as { env?: Envelope };
  if (!res.ok || !outer.env) throw new PhoneError(res.status, res.status === 503 ? 'desktop_offline' : `HTTP ${res.status}`);
  const reply = open<{ rid: string; status: number; body: unknown }>(key, outer.env);
  if (!reply || reply.rid !== rid) throw new PhoneError(0, 'bad_reply');
  return { status: reply.status, body: reply.body };
}

export interface PhoneEvent {
  type: 'board' | 'notice' | 'live';
  data: unknown;
}

interface LiveWatch {
  subscription: string;
  seq: number;
}
interface PhoneFrame extends LiveWatch {
  provider: string;
  id: string;
  snap: LiveSnapshot;
  cut?: boolean;
}

type WatchOffer = LiveWatch & { epoch: number; path: string };
let currentWatch: WatchOffer | undefined;
let offeredWatch: WatchOffer | undefined;
let eventsEpoch = 0;
let eventsOpen = false;
export const phoneWatchReady = () => eventsOpen && currentWatch?.epoch === eventsEpoch;
export function resetPhoneWatch() {
  currentWatch = offeredWatch = undefined;
}

export function acceptLiveFrame(watch: LiveWatch | undefined, data: unknown): data is PhoneFrame {
  if (!watch || !data || typeof data !== 'object') return false;
  if (!('subscription' in data) || data.subscription !== watch.subscription || !('seq' in data)) return false;
  if (typeof data.seq !== 'number' || !Number.isSafeInteger(data.seq) || data.seq <= watch.seq) return false;
  if (!('snap' in data) || !isLiveSnapshot(data.snap)) return false;
  if (!('provider' in data) || typeof data.provider !== 'string' || !('id' in data) || typeof data.id !== 'string') return false;
  if ('path' in watch && watch.path !== `/api/sessions/${data.provider}/${encodeURIComponent(data.id)}/live`) return false;
  watch.seq = data.seq;
  return true;
}

function takeFrame(data: unknown): data is PhoneFrame {
  if (acceptLiveFrame(offeredWatch, data)) {
    currentWatch = offeredWatch;
    offeredWatch = undefined;
    return true;
  }
  return acceptLiveFrame(currentWatch, data);
}

/** The deadline covers only the RPC. Its watch remains valid during the next renewal. */
export async function renewPhoneWatch(path: string, signal: AbortSignal): Promise<void> {
  const offer = { subscription: b64(nacl.randomBytes(12)), seq: 0, epoch: eventsEpoch, path };
  offeredWatch = offer;
  try {
    const { status, body } = await phoneRequest('GET', path, undefined, signal, offer.subscription);
    if (status !== 200) throw new PhoneError(status, 'live_watch_failed');
    const frame = (body as { frame?: unknown } | null)?.frame;
    if (takeFrame(frame)) window.dispatchEvent(new CustomEvent('seeagents:phone-live', { detail: frame }));
    // Older desktops deliver the initial snapshot on the event channel only.
    if (frame && currentWatch !== offer) throw new PhoneError(0, 'bad_live_snapshot');
  } catch (error) {
    if (offeredWatch === offer) offeredWatch = undefined;
    throw error;
  }
}

/**
 * LAN event-stream URL with a fresh, single-use proof sealed with the device key
 * (the device id alone does not open a stream).
 */
export function lanEventsUrl(device: string, key: Uint8Array, now = Date.now()): string {
  const proof = seal(key, { ts: now, rid: b64(nacl.randomBytes(12)), purpose: 'events' });
  return `/m/api/events?device=${encodeURIComponent(device)}&n=${proof.n}&c=${proof.c}`;
}

/** Live events from the desktop (decrypted). Returns a stop function. */
export function subscribe(onEvent: (e: PhoneEvent) => void, onOpen?: () => void, onLost?: () => void): () => void {
  const creds = loadCreds();
  if (!creds || typeof EventSource === 'undefined') return () => {};
  const key = keyOf(creds);
  const lan = creds.via === 'lan';
  let stopped = false;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let source: EventSource | undefined;
  const hidden = () => typeof document !== 'undefined' && document.hidden;
  const disconnect = () => {
    clearTimeout(retry);
    if (source) {
      source.onopen = source.onerror = source.onmessage = null;
      source.close();
      source = undefined;
    }
    eventsOpen = false;
  };
  const connect = () => {
    if (stopped || hidden()) return;
    const url = lan
      ? lanEventsUrl(creds.device, key)
      : `${creds.via}/v1/events/${creds.desktop}?device=${encodeURIComponent(creds.device)}&token=${relayToken(key)}`;
    const stream = source = new EventSource(url);
    stream.onopen = () => { eventsEpoch++; eventsOpen = true; onOpen?.(); };
    stream.onmessage = (m) => {
      try {
        const env = JSON.parse(m.data) as Envelope;
        const ev = open<PhoneEvent>(key, env);
        if (!stopped && ev && (ev.type !== 'live' || takeFrame(ev.data))) onEvent(ev);
      } catch { /* ignore malformed frames */ }
    };
    stream.onerror = () => {
      eventsOpen = false;
      onLost?.();
      // The browser retries a relay stream by itself, except after a failed
      // reconnect (non-200 or network error), which leaves it CLOSED for good.
      if (lan || stream.readyState === 2 /* EventSource.CLOSED */) {
        disconnect();
        if (!stopped && !hidden()) retry = setTimeout(connect, 3000);
      }
    };
  };
  const reopen = () => {
    disconnect();
    onLost?.();
    connect();
  };
  const foreground = () => {
    if (!hidden()) reopen();
    else if (!lan) disconnect();
    else clearTimeout(retry);
  };
  connect();
  if (typeof document !== 'undefined') document.addEventListener('visibilitychange', foreground);
  window.addEventListener('seeagents:phone-reconnect', reopen);
  return () => {
    stopped = true;
    if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', foreground);
    window.removeEventListener('seeagents:phone-reconnect', reopen);
    disconnect();
  };
}

/**
 * Ask for Web Push through the relay (secure origins only). Returns whether it is on.
 * Replace a possibly stale subscription once, then retry failed relay registrations.
 */
let pushInflight: Promise<boolean> | null = null;

/** The relay the notices come through: also when the computer shown is on the local network. */
function pushRelay(): string | null {
  const creds = loadCreds();
  if (!creds) return null;
  return creds.via !== 'lan' ? creds.via : readHosts().hosts.find((h) => h.via !== 'lan')?.via ?? null;
}

/** Notices are allowed on this phone, and a computer sends them through the relay. */
export const pushWanted = (): boolean =>
  typeof Notification !== 'undefined' && Notification.permission === 'granted' && pushRelay() !== null;

export function enablePush(): Promise<boolean> {
  pushInflight ??= renewPush().finally(() => { pushInflight = null; });
  return pushInflight;
}

interface PushRetry {
  endpoint: string;
  registered: string[];
}
let pendingPush: PushRetry | null = null;

async function renewPush(): Promise<boolean> {
  const creds = loadCreds();
  const via = pushRelay();
  if (!creds || !via || !('serviceWorker' in navigator) || !('PushManager' in window)) return false;
  if ((await Notification.requestPermission()) !== 'granted') return false;
  const reg = await navigator.serviceWorker.ready;
  const vapid = await fetch(`${via}/v1/vapid`);
  if (!vapid.ok) return false;
  const { public_key } = (await vapid.json()) as { public_key: string };
  const serverKey = unb64(public_key);
  const existing = await reg.pushManager.getSubscription();
  // Keep the replacement subscription across retries, including a page reload.
  const retryKey = `seeagents.push-retry.${via}`;
  let retry = pendingPush;
  try { retry ??= JSON.parse(localStorage.getItem(retryKey) ?? 'null'); } catch { /* memory fallback */ }
  const retrying = Boolean(existing && retry && existing.endpoint === retry.endpoint && Array.isArray(retry.registered));
  // One made for this relay's key still works. Dropping it first would leave no
  // notifications at all when the new one cannot be registered.
  const madeFor = existing?.options?.applicationServerKey;
  const sameKey = Boolean(madeFor && b64(new Uint8Array(madeFor)) === b64(serverKey));
  const reuse = retrying || sameKey;
  if (existing && !reuse) await existing.unsubscribe();
  const sub = reuse ? existing! : await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: serverKey });
  const registered = new Set<string>(retrying ? retry!.registered : []);
  const hosts = readHosts().hosts.filter((h) => h.via === via);
  const results = await Promise.all(hosts.map(async (h) => {
    if (registered.has(h.device + '/' + h.desktop)) return true;
    try {
      const res = await fetch(`${h.via}/v1/push/${h.desktop}`, {
        method: 'POST',
        headers: relayHeaders(h, keyOf(h)),
        body: JSON.stringify({ device: h.device, subscription: sub.toJSON() }),
      });
      if (res.ok) registered.add(h.device + '/' + h.desktop);
      return res.ok;
    } catch {
      return false;
    }
  }));
  const complete = (creds.via === 'lan' || hosts.some(h => h.desktop === creds.desktop)) && results.every(Boolean);
  pendingPush = complete ? null : { endpoint: sub.endpoint, registered: [...registered] };
  try {
    if (pendingPush) localStorage.setItem(retryKey, JSON.stringify(pendingPush));
    else localStorage.removeItem(retryKey);
  } catch { /* memory fallback */ }
  return complete;
}
