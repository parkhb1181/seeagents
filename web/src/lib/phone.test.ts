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
  const watch = { subscription: 'new', seq: 0 };
  const snap = { version: 1, segment: 1, running: true, done: false, text: 'hello' };
  const target = { provider: 'claude', id: 'test' };
  expect(acceptLiveFrame(watch, { ...target, subscription: 'old', seq: 10, snap })).toBe(false);
  expect(acceptLiveFrame(watch, { ...target, subscription: 'new', seq: 3, snap })).toBe(true);
  for (const seq of [3, 2, 3.5]) expect(acceptLiveFrame(watch, { ...target, subscription: 'new', seq, snap })).toBe(false);
  expect(acceptLiveFrame(watch, { ...target, subscription: 'new', seq: 4, snap: {} })).toBe(false);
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

it('delivers done at 11s, keeps the old watch through a failed renewal, and promotes only a validated snapshot', async () => {
  const { vi } = await import('vitest');
  vi.useFakeTimers();
  const key = new Uint8Array(32).fill(7);
  const host = { desktop: 'fixture', device: 'phone', key: b64(key), via: 'lan' };
  vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ active: host.desktop, hosts: [host] }) });
  vi.stubGlobal('window', new EventTarget());
  let source!: { onmessage: (m: { data: string }) => void };
  vi.stubGlobal('EventSource', class {
    constructor() { source = this as unknown as typeof source; }
    close() {}
  });
  const snap = { version: 1, segment: 1, text: 'first', running: true, user: null, done: false };
  const frame = (subscription: string, seq: number, done = false) => ({
    provider: 'claude', id: 'test', subscription, seq, snap: { ...snap, running: !done, done },
  });
  let rid = '';
  let status = 200;
  let finish: (() => void) | undefined;
  let defer = false;
  vi.stubGlobal('fetch', vi.fn(async (_url, init) => {
    rid = open<{ rid: string }>(key, JSON.parse(init.body).env)!.rid;
    const env = seal(key, { rid, status, body: status === 200 ? { frame: frame(rid, 1) } : {} });
    if (defer) await new Promise<void>(r => { finish = r; });
    return { ok: true, status: 200, json: async () => ({ env }) };
  }));
  let stop: (() => void) | undefined;
  try {
    vi.resetModules();
    const { renewPhoneWatch, subscribe } = await import('./phone');
    const seen: unknown[] = [];
    window.addEventListener('seeagents:phone-live', e => seen.push((e as CustomEvent).detail));
    stop = subscribe(e => seen.push(e.data));
    const path = '/api/sessions/claude/test/live';
    const rpc = new AbortController();
    setTimeout(() => rpc.abort(), 10_000);
    await renewPhoneWatch(path, rpc.signal);
    const first = rid;
    expect(seen).toEqual([frame(first, 1)]);
    const deliver = (data: unknown) => source.onmessage({ data: JSON.stringify(seal(key, { type: 'live', data })) });
    await vi.advanceTimersByTimeAsync(11_000);
    expect(rpc.signal.aborted).toBe(true);
    deliver(frame(first, 2, true));
    expect(seen.at(-1)).toEqual(frame(first, 2, true));
    await vi.advanceTimersByTimeAsync(4000);
    status = 503;
    await expect(renewPhoneWatch(path, new AbortController().signal)).rejects.toMatchObject({ status: 503 });
    deliver(frame(first, 3, true));
    expect(seen.at(-1)).toEqual(frame(first, 3, true));
    status = 200;
    defer = true;
    const next = renewPhoneWatch(path, new AbortController().signal);
    const second = rid;
    deliver({ ...frame(second, 1), snap: null });
    deliver(frame(first, 4, true));
    expect(seen.at(-1)).toEqual(frame(first, 4, true));
    deliver(frame(second, 2, true)); // first valid new event beats the RPC reply
    finish!();
    await next;
    deliver(frame(first, 5));
    expect(seen.at(-1)).toEqual(frame(second, 2, true));
    expect(seen).toHaveLength(5);
  } finally {
    stop?.();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('pauses relay events in the background and reconnects once on foreground', async () => {
  const { vi } = await import('vitest');
  const key = b64(new Uint8Array(32).fill(7));
  const host = { desktop: 'fixture', device: 'phone', key, via: 'https://relay.example' };
  vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ active: host.desktop, hosts: [host] }) });
  vi.stubGlobal('window', new EventTarget());
  const doc = Object.assign(new EventTarget(), { hidden: false });
  vi.stubGlobal('document', doc);
  const streams: { close: ReturnType<typeof vi.fn> }[] = [];
  vi.stubGlobal('EventSource', class {
    close = vi.fn();
    constructor() { streams.push(this); }
  });
  let stop: (() => void) | undefined;
  try {
    vi.resetModules();
    const { subscribe } = await import('./phone');
    stop = subscribe(() => {});
    expect(streams).toHaveLength(1);
    doc.hidden = true;
    doc.dispatchEvent(new Event('visibilitychange'));
    expect(streams[0].close).toHaveBeenCalledOnce();
    doc.hidden = false;
    doc.dispatchEvent(new Event('visibilitychange'));
    expect(streams).toHaveLength(2);
  } finally {
    stop?.();
    vi.unstubAllGlobals();
  }
});

it('reopens a relay stream the browser gave up on, but leaves a retrying one alone', async () => {
  const { vi } = await import('vitest');
  vi.useFakeTimers();
  const key = b64(new Uint8Array(32).fill(7));
  const host = { desktop: 'fixture', device: 'phone', key, via: 'https://relay.example' };
  vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ active: host.desktop, hosts: [host] }) });
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }));
  const streams: { readyState: number; onerror: (() => void) | null }[] = [];
  vi.stubGlobal('EventSource', class {
    readyState = 0;
    onerror: (() => void) | null = null;
    close() {}
    constructor() { streams.push(this); }
  });
  let stop: (() => void) | undefined;
  try {
    vi.resetModules();
    const { subscribe } = await import('./phone');
    stop = subscribe(() => {});
    streams[0].onerror!(); // CONNECTING: the browser is retrying
    await vi.advanceTimersByTimeAsync(5000);
    expect(streams).toHaveLength(1);
    streams[0].readyState = 2;
    streams[0].onerror!();
    await vi.advanceTimersByTimeAsync(5000);
    expect(streams).toHaveLength(2);
  } finally {
    stop?.();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

describe('forgetting a computer that is still connected', () => {
  const via = 'https://relay.example';
  const serverKey = new Uint8Array(65).fill(2);
  const host = (id: string, over = via) => ({ desktop: 'd_' + id, device: 'p_' + id, key: b64(new Uint8Array(32).fill(1)), via: over, name: 'Phone' });

  /** A phone whose notices are on, showing the first computer. */
  async function phone(hosts: ReturnType<typeof host>[], unsubscribe: () => Promise<boolean>) {
    const { vi } = await import('vitest');
    const rows = new Map([['seeagents.phone.hosts', JSON.stringify({ active: hosts[0].desktop, hosts })]]);
    let made = 0;
    const push = { sub: null as null | object, sent: [] as string[], asked: vi.fn(async () => 'granted') };
    const subscribe = async () => {
      const endpoint = `https://push.example/${++made}`;
      push.sub = { endpoint, options: { applicationServerKey: serverKey.buffer }, toJSON: () => ({ endpoint }),
        unsubscribe: async () => { const ok = await unsubscribe(); if (ok) push.sub = null; return ok; } };
      return push.sub;
    };
    await subscribe();
    const reg = { pushManager: { getSubscription: async () => push.sub, subscribe } };
    vi.stubGlobal('localStorage', { getItem: (k: string) => rows.get(k) ?? null, setItem: (k: string, v: string) => rows.set(k, v), removeItem: (k: string) => rows.delete(k) });
    vi.stubGlobal('indexedDB', { open: () => {
      const tx = { oncomplete: () => {}, objectStore: () => ({ put: () => {}, delete: () => {} }) };
      const req = { result: { transaction: () => tx, close: () => {} }, onsuccess: () => {} };
      queueMicrotask(() => { req.onsuccess(); queueMicrotask(() => tx.oncomplete()); });
      return req;
    } });
    vi.stubGlobal('window', { PushManager: class {} });
    vi.stubGlobal('navigator', { serviceWorker: { ready: Promise.resolve(reg), getRegistration: async () => reg } });
    vi.stubGlobal('Notification', { permission: 'granted', requestPermission: push.asked });
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: { body: string }) => {
      if (url.endsWith('/v1/vapid')) return { ok: true, json: async () => ({ public_key: b64(serverKey) }) };
      push.sent.push(`${url.split('/').at(-1)} ${JSON.parse(init!.body).subscription.endpoint}`);
      return { ok: true };
    }));
    /** The page as it is loaded (again). */
    const load = async () => { vi.resetModules(); return import('./phone'); };
    return { push, load, left: () => JSON.parse(rows.get('seeagents.phone.hosts')!).hosts.map((h: PhoneCreds) => h.desktop), end: () => vi.unstubAllGlobals() };
  }

  it.each([['the relay', via], ['the local network', 'lan']])('ends its notices, and those that stay get a new subscription (first one left over %s)', async (_, first) => {
    const p = await phone([host('gone'), host('a', first), host('b'), host('c')], async () => true);
    try {
      await (await p.load()).forgetCreds();
      expect(p.push.sub).toBeNull();
      const app = await p.load();
      expect(app.loadCreds()?.desktop).toBe('d_a');
      expect(app.pushWanted()).toBe(true);
      expect(await app.enablePush()).toBe(true);
      const relayed = first === 'lan' ? ['d_b', 'd_c'] : ['d_a', 'd_b', 'd_c'];
      expect(p.push.sent).toEqual(relayed.map(d => `${d} https://push.example/2`));
    } finally { p.end(); }
  });

  it('forgets it all the same when the subscription cannot be ended', async () => {
    const { vi } = await import('vitest');
    for (const unsubscribe of [async () => false, async () => { throw new Error('offline'); }, () => new Promise<boolean>(() => {})]) {
      const p = await phone([host('gone'), host('a')], unsubscribe);
      vi.useFakeTimers();
      try {
        const forgotten = (await p.load()).forgetCreds();
        await vi.advanceTimersByTimeAsync(10_000);
        await forgotten;
        expect(p.left()).toEqual(['d_a']);
      } finally { vi.useRealTimers(); p.end(); }
    }
  });

  it('leaves the notices of the others alone when it was reached over the local network', async () => {
    const p = await phone([host('gone', 'lan'), host('a')], async () => true);
    try {
      await (await p.load()).forgetCreds();
      expect(p.left()).toEqual(['d_a']);
      expect(p.push.sub).not.toBeNull();
    } finally { p.end(); }
  });

  it('does not switch notices on where they are off, or where no computer uses the relay', async () => {
    const { vi } = await import('vitest');
    const p = await phone([host('a', 'lan'), host('b')], async () => true);
    try {
      for (const permission of ['default', 'denied']) {
        vi.stubGlobal('Notification', { permission, requestPermission: p.push.asked });
        expect((await p.load()).pushWanted()).toBe(false);
      }
    } finally { p.end(); }
    const lan = await phone([host('a', 'lan')], async () => true);
    try {
      const app = await lan.load();
      expect(app.pushWanted()).toBe(false);
      expect(await app.enablePush()).toBe(false);
      expect(lan.push.asked).not.toHaveBeenCalled();
    } finally { lan.end(); }
  });
});

it('keeps a push subscription that was made for the same relay key', async () => {
  const { vi } = await import('vitest');
  const a = { desktop: 'd_a', device: 'p_a', key: b64(new Uint8Array(32).fill(1)), via: 'https://relay.example', name: 'Phone' };
  const key = new Uint8Array(65).fill(2);
  const unsubscribe = vi.fn().mockResolvedValue(true);
  const sub = { endpoint: 'https://push.example/old', options: { applicationServerKey: key.buffer }, unsubscribe, toJSON: () => ({}) };
  const subscribe = vi.fn().mockResolvedValue(sub);
  vi.stubGlobal('localStorage', { getItem: (k: string) => k.startsWith('seeagents.push-retry') ? null : JSON.stringify({ active: a.desktop, hosts: [a] }), setItem: vi.fn(), removeItem: vi.fn() });
  vi.stubGlobal('window', { PushManager: class {} });
  vi.stubGlobal('navigator', { serviceWorker: { ready: Promise.resolve({ pushManager: { getSubscription: async () => sub, subscribe } }) } });
  vi.stubGlobal('Notification', { requestPermission: async () => 'granted' });
  const fetch = vi.fn(async (url: string) => url.endsWith('/v1/vapid') ? { ok: true, json: async () => ({ public_key: b64(key) }) } : { ok: false });
  vi.stubGlobal('fetch', fetch);
  try {
    vi.resetModules();
    const { enablePush } = await import('./phone');
    expect(await enablePush()).toBe(false);
    expect(unsubscribe).not.toHaveBeenCalled();
    expect(subscribe).not.toHaveBeenCalled();
    expect(fetch).toHaveBeenCalledWith(expect.stringContaining('/v1/push/d_a'), expect.anything());
  } finally { vi.unstubAllGlobals(); }
});
