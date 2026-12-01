/**
 * Phone side of the SeeAgents phone protocol (docs/REMOTE-PROTOCOL.md).
 *
 * The same web app runs on a paired phone. There it has no `/api`: every request is
 * sealed with this phone's key (NaCl secretbox, via tweetnacl — `crypto.subtle` is not
 * available on a plain-http LAN page) and sent to the desktop either directly on the
 * local network (`/m/api/rpc`) or through the relay (`/v1/rpc/<desktop>`).
 */
import nacl from 'tweetnacl';
import { sha256 } from '@noble/hashes/sha256';

const STORE = 'seeagents.phone';

export interface PhoneCreds {
  desktop: string;
  device: string;
  /** base64url device key */
  key: string;
  /** `lan` (same origin) or a relay origin (`https://…`). */
  via: 'lan' | string;
  name: string;
}

const enc = new TextEncoder();
const dec = new TextDecoder();

export function b64(bytes: Uint8Array): string {
  let s = '';
  for (const b of bytes) s += String.fromCharCode(b);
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

export function loadCreds(): PhoneCreds | null {
  try {
    const raw = localStorage.getItem(STORE);
    const c = raw ? (JSON.parse(raw) as PhoneCreds) : null;
    return c && c.device && c.key && c.desktop ? c : null;
  } catch {
    return null;
  }
}

export function forgetCreds() {
  localStorage.removeItem(STORE);
  void workerKey(null);
}

/**
 * Give the service worker the device key (IndexedDB is the storage both can reach),
 * so it can open the sealed text of a push. `null` removes it.
 */
export function workerKey(key: string | null): Promise<void> {
  return new Promise((resolve) => {
    if (typeof indexedDB === 'undefined') return resolve();
    const req = indexedDB.open('seeagents', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('kv');
    req.onerror = () => resolve();
    req.onsuccess = () => {
      const db = req.result;
      const tx = db.transaction('kv', 'readwrite');
      if (key) tx.objectStore('kv').put(key, 'device_key');
      else tx.objectStore('kv').delete('device_key');
      tx.oncomplete = tx.onerror = () => {
        db.close();
        resolve();
      };
    };
  });
}

/** Phone mode: on a phone origin with a pairing. */
/** Where the Android app is published (a GitHub release asset of this repository). */
export const APK_URL = 'https://github.com/parkhb1181/seeagents/releases/latest/download/seeagents-android.apk';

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
  const inner = open<{ device_key: string }>(pairWrap(secret), body.box);
  if (!inner) throw new Error('bad_pairing_answer');
  const creds: PhoneCreds = { desktop, device: body.device_id, key: inner.device_key, via: relay ?? 'lan', name };
  localStorage.setItem(STORE, JSON.stringify(creds));
  void workerKey(creds.key);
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
export async function phoneRequest(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<{ status: number; body: unknown }> {
  const creds = loadCreds();
  if (!creds) throw new PhoneError(401, 'unpaired');
  const key = keyOf(creds);
  const rid = b64(nacl.randomBytes(12));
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
  type: 'board' | 'notice';
  data: unknown;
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
export function subscribe(onEvent: (e: PhoneEvent) => void): () => void {
  const creds = loadCreds();
  if (!creds || typeof EventSource === 'undefined') return () => {};
  const key = keyOf(creds);
  const lan = creds.via === 'lan';
  let stopped = false;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let source: EventSource;
  const connect = () => {
    const url = lan
      ? lanEventsUrl(creds.device, key)
      : `${creds.via}/v1/events/${creds.desktop}?device=${encodeURIComponent(creds.device)}&token=${relayToken(key)}`;
    source = new EventSource(url);
    source.onmessage = (m) => {
      try {
        const env = JSON.parse(m.data) as Envelope;
        const ev = open<PhoneEvent>(key, env);
        if (ev) onEvent(ev);
      } catch {
        /* ignore malformed frames */
      }
    };
    if (lan) {
      // A LAN proof works once: reconnect with a new one instead of the browser's retry.
      source.onerror = () => {
        source.close();
        if (!stopped) retry = setTimeout(connect, 3000);
      };
    }
  };
  connect();
  return () => {
    stopped = true;
    clearTimeout(retry);
    source.close();
  };
}

/**
 * Ask for Web Push through the relay (secure origins only). Returns whether it is on.
 * Each call hands the relay a new subscription: the relay drops one the push service
 * reports gone, and an old one kept in the browser would be sent back dead.
 */
export async function enablePush(): Promise<boolean> {
  const creds = loadCreds();
  if (!creds || creds.via === 'lan' || !('serviceWorker' in navigator) || !('PushManager' in window)) return false;
  if ((await Notification.requestPermission()) !== 'granted') return false;
  const reg = await navigator.serviceWorker.ready;
  const { public_key } = (await (await fetch(`${creds.via}/v1/vapid`)).json()) as { public_key: string };
  await (await reg.pushManager.getSubscription())?.unsubscribe().catch(() => false);
  const sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: unb64(public_key) });
  const res = await fetch(`${creds.via}/v1/push/${creds.desktop}`, {
    method: 'POST',
    headers: relayHeaders(creds, keyOf(creds)),
    body: JSON.stringify({ device: creds.device, subscription: sub.toJSON() }),
  });
  return res.ok;
}
