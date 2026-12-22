// Desktop keys survive process restarts and never go in browser storage. Phones
// use their existing per-device pairing key, scoped to the selected desktop.
import { sha256 } from '@noble/hashes/sha256';
import nacl from 'tweetnacl';
import { b64, unb64, loadCreds, isPhoneOrigin } from './phone';
import { currentToken } from './auth';

let desktopKey: Uint8Array | undefined;
let loading: Promise<void> | undefined;
let retries = 0;
const encoder = new TextEncoder();

export function prepareRecovery(): Promise<void> {
  if (typeof window === 'undefined' || isPhoneOrigin() || desktopKey || !currentToken()) return Promise.resolve();
  return loading ??= (async () => {
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), 3000);
    try {
      const res = await fetch('/api/chat-recovery/key', {
        headers: { Authorization: 'Bearer ' + currentToken() }, cache: 'no-store', signal: abort.signal,
      });
      if (res.ok) {
        const key = unb64((await res.json()).key);
        if (key.length === 32) { desktopKey = key; saveWaiting(); for (const ready of [...keyWaiters]) ready(); }
      }
    } catch { /* The backend journal also preserves submitted messages. */ }
    finally {
      clearTimeout(timer);
      loading = undefined;
      // The app opens without the key when the server is slow; drafts need it later too.
      if (!desktopKey) {
        noKey = true;
        for (const name of waiting.keys()) mark(name, true);
        if (retries < 10) setTimeout(() => void prepareRecovery(), 3000 * ++retries);
      }
    }
  })();
}

// Values only in memory: `waiting` for the key, `unsaved` after a write that failed. The
// screens that hold them say so (see `useUnsaved`).
const waiting = new Map<string, unknown>();
const unsaved = new Set<string>();
const watching = new Set<() => void>();
let noKey = false;

function mark(name: string, failed: boolean) {
  if (failed === unsaved.has(name)) return;
  if (failed) unsaved.add(name); else unsaved.delete(name);
  for (const refresh of watching) refresh();
}

export const isUnsaved = (name: string): boolean => unsaved.has(name);
export function watchUnsaved(refresh: () => void): () => void {
  watching.add(refresh);
  return () => { watching.delete(refresh); };
}

const keyWaiters = new Set<() => void>();
/** Runs `ready` when the key comes: what was saved before can be read only then, and must
 * not be written over by a screen that opened without it. */
export function onRecoveryKey(ready: () => void): () => void {
  keyWaiters.add(ready);
  return () => { keyWaiters.delete(ready); };
}

/** The key came late: save what was written meanwhile, but never over an older value. */
function saveWaiting() {
  noKey = false;
  for (const [name, value] of [...waiting]) {
    waiting.delete(name);
    if (savedValue(name) === undefined) saveValue(name, value);
    else mark(name, true);
  }
}

function slot(name: string) {
  if (typeof window === 'undefined') return;
  const creds = isPhoneOrigin() ? loadCreds() : null;
  const secret = creds ? unb64(creds.key) : desktopKey;
  if (!secret) return;
  const hash = sha256.create().update(secret).update(encoder.encode('seeagents-recovery:' + name)).digest();
  return { key: hash, name: 'seeagents.recovery.' + b64(sha256(hash).slice(0, 16)) };
}

/** The browser storage key of a value, to recognise a change made in another window. */
export const savedValueKey = (name: string): string | undefined => slot(name)?.name;

export function savedValue<T>(name: string): T | undefined {
  try {
    const s = slot(name);
    const raw = s && localStorage.getItem(s.name);
    if (!s || !raw) return;
    const [nonce, ciphertext] = raw.split('.');
    const body = nacl.secretbox.open(unb64(ciphertext), unb64(nonce), s.key);
    if (body) return JSON.parse(new TextDecoder().decode(body)) as T;
  } catch { /* Ignore corrupt or unavailable browser storage. */ }
}

/** `false` when the value could not be written (storage full): it is only in memory then. */
export function saveValue(name: string, value?: unknown): boolean {
  const s = slot(name);
  if (!s) {
    if (value === undefined) waiting.delete(name); else waiting.set(name, value);
    mark(name, noKey && value !== undefined);
    return true;
  }
  try {
    if (value === undefined) { localStorage.removeItem(s.name); mark(name, false); return true; }
    const nonce = nacl.randomBytes(24);
    const body = nacl.secretbox(encoder.encode(JSON.stringify(value)), nonce, s.key);
    localStorage.setItem(s.name, b64(nonce) + '.' + b64(body));
    mark(name, false);
    return true;
  } catch { mark(name, true); return false; /* Retain the in-memory copy when WebView storage is full. */ }
}

export function recoveryRowPrefix(session: string): string | undefined {
  const s = slot('pending:' + session);
  return s && s.name + ':';
}

/** Store each send separately so two windows cannot overwrite each other's rows. */
export function writeRecoveryRow(session: string, receipt: string, value?: unknown) {
  const s = slot('pending:' + session);
  if (!s) return false;
  const name = s.name + ':' + receipt;
  try {
    if (value === undefined) { localStorage.removeItem(name); return true; }
    const nonce = nacl.randomBytes(24);
    localStorage.setItem(name, b64(nonce) + '.' + b64(nacl.secretbox(encoder.encode(JSON.stringify(value)), nonce, s.key)));
    return true;
  } catch { return false; }
}

export function hasRecoveryRow(session: string, receipt: string): boolean {
  try {
    const s = slot('pending:' + session);
    return Boolean(s && localStorage.getItem(s.name + ':' + receipt));
  } catch { return false; }
}

export function readRecoveryRows<T>(session: string): T[] {
  const s = slot('pending:' + session);
  const rows: T[] = [];
  if (!s) return rows;
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const name = localStorage.key(i);
      if (!name?.startsWith(s.name + ':')) continue;
      const raw = localStorage.getItem(name);
      if (!raw) continue;
      try {
        const [n,c] = raw.split('.');
        const body = nacl.secretbox.open(unb64(c), unb64(n), s.key);
        if (body) rows.push(JSON.parse(new TextDecoder().decode(body)));
      } catch { /* Other intact messages can still be recovered. */ }
    }
  } catch { /* Storage disabled. */ }
  return rows;
}

/** Version 7, with the time in it: after a damaged receipt file was replaced, the server
 * can tell what may have been sent before. */
export function newReceiptId(): string {
  const b = nacl.randomBytes(16);
  const now = Date.now();
  for (let i = 0; i < 6; i++) b[i] = Math.floor(now / 2 ** (8 * (5 - i))) & 255;
  b[6] = (b[6] & 15) | 112;
  b[8] = (b[8] & 63) | 128;
  const h = Array.from(b, n => n.toString(16).padStart(2, '0')).join('');
  return [h.slice(0,8),h.slice(8,12),h.slice(12,16),h.slice(16,20),h.slice(20)].join('-');
}
