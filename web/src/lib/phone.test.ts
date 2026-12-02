import { describe, expect, it } from 'vitest';
import nacl from 'tweetnacl';
import { b64, lanEventsUrl, open, pairProof, pairWrap, pairingFromHash, relayToken, seal, unb64 } from './phone';

describe('phone envelope', () => {
  it('round-trips and rejects a wrong key or a tampered box', () => {
    const key = nacl.randomBytes(32);
    const env = seal(key, { a: 1, s: '한글' });
    expect(open(key, env)).toEqual({ a: 1, s: '한글' });
    expect(open(nacl.randomBytes(32), env)).toBeNull();
    const c = unb64(env.c);
    c[0] ^= 1;
    expect(open(key, { ...env, c: b64(c) })).toBeNull();
  });

  it('base64url has no padding and round-trips', () => {
    const bytes = Uint8Array.from([251, 255, 0, 62, 63]);
    const text = b64(bytes);
    expect(text).not.toMatch(/[+/=]/);
    expect(Array.from(unb64(text))).toEqual(Array.from(bytes));
  });

  // Same tags and hash as src/phone_crypto.rs (sha256(tag || secret)).
  it('proof and wrap key match the desktop derivation', () => {
    const secret = new Uint8Array(32).fill(7);
    expect(pairProof(secret)).toBe(pairProof(secret));
    expect(pairWrap(secret)).toHaveLength(32);
    expect(b64(pairWrap(secret))).not.toBe(pairProof(secret));
    // Same values as src/phone_crypto.rs.
    expect(pairProof(secret)).toBe('GT1MLUbD5LkhKTZ2MbI3SXZmTa5pLuVjvQgugSYetZQ');
    expect(relayToken(secret)).toBe('kBJNEa0B8sFLsxBF9S4qC2qTBIJZEnOLqRefjMBqSCI');
  });
});

describe('pairingFromHash', () => {
  const secret = b64(new Uint8Array(32).fill(1));
  const d = 'd_' + '0'.repeat(32);
  it('reads the QR fragment', () => {
    const p = pairingFromHash(`#p=${secret}&d=${d}&r=${encodeURIComponent('https://relay.example')}`, 'https://relay.example');
    expect(p?.desktop).toBe(d);
    expect(p?.relay).toBe('https://relay.example');
    expect(p?.secret).toHaveLength(32);
  });
  it('refuses bad ids, short secrets and plain-http relays', () => {
    expect(pairingFromHash(`#p=${secret}&d=d_xyz`)).toBeNull();
    expect(pairingFromHash(`#p=${b64(new Uint8Array(8))}&d=${d}`)).toBeNull();
    expect(pairingFromHash(`#p=${secret}&d=${d}&r=${encodeURIComponent('http://evil.example')}`, 'http://evil.example')).toBeNull();
    // A link served from one place can never point the phone at another relay.
    expect(pairingFromHash(`#p=${secret}&d=${d}&r=${encodeURIComponent('https://evil.example')}`, 'https://relay.example')).toBeNull();
    expect(pairingFromHash(`#p=${secret}&d=${d}`, 'http://192.168.0.2:4748')?.relay).toBeNull();
    expect(pairingFromHash('#/settings')).toBeNull();
  });
});

describe('LAN event stream proof', () => {
  it('is sealed with the device key, fresh each time', () => {
    const key = nacl.randomBytes(32);
    const a = new URL(lanEventsUrl('p_1', key, 1000), 'http://x');
    const b = new URL(lanEventsUrl('p_1', key, 1000), 'http://x');
    expect(a.pathname).toBe('/m/api/events');
    expect(a.searchParams.get('device')).toBe('p_1');
    const proof = open<{ ts: number; rid: string; purpose: string }>(key, {
      n: a.searchParams.get('n')!,
      c: a.searchParams.get('c')!,
    });
    expect(proof).toMatchObject({ ts: 1000, purpose: 'events' });
    expect(a.searchParams.get('n')).not.toBe(b.searchParams.get('n'));
    expect(open(nacl.randomBytes(32), { n: a.searchParams.get('n')!, c: a.searchParams.get('c')! })).toBeNull();
  });
});

import { readHosts, withHost, hostLabel, type PhoneCreds } from './phone';

describe('paired computer list', () => {
  const old: PhoneCreds = { desktop: 'd_old', device: 'p_old', key: 'old-key', via: 'https://relay.example', name: 'Phone' };
  const next = { ...old, desktop: 'd_new', device: 'p_new', key: 'new-key', desktopName: 'Office PC' };
  it('migrates the legacy pairing once and retains it on adding another computer', () => {
    const data = new Map([['seeagents.phone', JSON.stringify(old)]]);
    const storage = {
      getItem: (k: string) => data.get(k) ?? null,
      setItem: (k: string, v: string) => void data.set(k, v),
      removeItem: (k: string) => void data.delete(k),
    };
    expect(readHosts(storage)).toEqual({ active: old.desktop, hosts: [old] });
    expect(data.has('seeagents.phone')).toBe(false);
    const state = withHost(readHosts(storage), next);
    expect(state).toEqual({ active: next.desktop, hosts: [old, next] });
    expect(withHost(state, { ...next, key: 'rotated' }).hosts).toEqual([old, { ...next, key: 'rotated' }]);
    expect(hostLabel(next)).toBe('Office PC');
  });
});

it('does not redirect an already open tab to another host when another tab changes selection', async () => {
  const { vi } = await import('vitest');
  const a = { desktop: 'd_a', device: 'p_a', key: 'a', via: 'lan', name: 'Phone' };
  const b = { ...a, desktop: 'd_b', device: 'p_b' };
  let active = a.desktop;
  vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ active, hosts: [a, b] }) });
  try {
    vi.resetModules();
    const { loadCreds } = await import('./phone');
    expect(loadCreds()).toEqual(a);
    active = b.desktop;
    expect(loadCreds()).toEqual(a);
  } finally {
    vi.unstubAllGlobals();
  }
});

it('retries just the failed PC without replacing the push subscription again', async () => {
  const { vi } = await import('vitest');
  const via = 'https://relay.example';
  const a = { desktop: 'd_a', device: 'p_a', key: b64(new Uint8Array(32).fill(1)), via, name: 'Phone' };
  const b = { ...a, desktop: 'd_b', device: 'p_b' };
  const unsubscribe = vi.fn().mockResolvedValue(true);
  const sub = { endpoint: 'https://push.example/new', toJSON: () => ({ endpoint: 'https://push.example/new' }) };
  const subscribe = vi.fn().mockResolvedValue(sub);
  let fail = true;
  const fetch = vi.fn(async (url: string) => url.endsWith('/v1/vapid')
    ? { ok: true, json: async () => ({ public_key: b64(new Uint8Array(65).fill(2)) }) }
    : { ok: !url.endsWith(b.desktop) || !fail });
  vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ active: a.desktop, hosts: [a, b] }) });
  vi.stubGlobal('window', { PushManager: class {} });
  vi.stubGlobal('navigator', { serviceWorker: { ready: Promise.resolve({ pushManager: {
    getSubscription: async () => subscribe.mock.calls.length ? sub : { unsubscribe }, subscribe,
  } }) } });
  vi.stubGlobal('Notification', { requestPermission: async () => 'granted' });
  vi.stubGlobal('fetch', fetch);
  try {
    vi.resetModules();
    const { enablePush } = await import('./phone');
    expect(await enablePush()).toBe(false);
    fail = false;
    expect(await enablePush()).toBe(true);
    expect(unsubscribe).toHaveBeenCalledOnce();
    expect(subscribe).toHaveBeenCalledOnce();
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([
      via + '/v1/vapid', via + '/v1/push/d_a', via + '/v1/push/d_b',
      via + '/v1/vapid', via + '/v1/push/d_b',
    ]);
  } finally {
    vi.unstubAllGlobals();
  }
});

it('only accepts increasing snapshots for the current live request', async () => {
  const { acceptLiveFrame } = await import('./phone');
  const ctl = new AbortController();
  const watch = { subscription: 'new', seq: 0, signal: ctl.signal };
  expect(acceptLiveFrame(watch, { subscription: 'old', seq: 10 })).toBe(false);
  expect(acceptLiveFrame(watch, { subscription: 'new', seq: 3 })).toBe(true);
  for (const seq of [3, 2, 3.5]) expect(acceptLiveFrame(watch, { subscription: 'new', seq })).toBe(false);
  ctl.abort();
  expect(acceptLiveFrame(watch, { subscription: 'new', seq: 4 })).toBe(false);
});

it('keeps the local pairing until the worker key deletion commits', async () => {
  const { vi } = await import('vitest');
  const host = { desktop: 'd_a', device: 'p_a', key: 'key', via: 'lan', name: 'Phone' };
  const setItem = vi.fn();
  vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ active: host.desktop, hosts: [host] }), setItem });
  const tx = { objectStore: () => ({ put: vi.fn(), delete: vi.fn() }), onabort: () => {}, oncomplete: () => {} };
  const req = { result: { transaction: () => tx, close: vi.fn() }, onsuccess: () => {} };
  vi.stubGlobal('indexedDB', { open: () => req });
  try {
    vi.resetModules();
    const { forgetCreds, loadCreds } = await import('./phone');
    const aborted = forgetCreds();
    req.onsuccess();
    tx.onabort();
    await expect(aborted).rejects.toThrow();
    expect(setItem).not.toHaveBeenCalled();
    expect(loadCreds()).toEqual(host);
    const retry = forgetCreds();
    req.onsuccess();
    expect(setItem).not.toHaveBeenCalled();
    tx.oncomplete();
    await retry;
    expect(setItem).toHaveBeenCalledWith('seeagents.phone.hosts', JSON.stringify({ active: null, hosts: [] }));
    expect(loadCreds()).toBeNull();
  } finally {
    vi.unstubAllGlobals();
  }
});
