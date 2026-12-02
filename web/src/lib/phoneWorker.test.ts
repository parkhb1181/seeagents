import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { webcrypto } from 'node:crypto';
import { expect, it, vi } from 'vitest';
import nacl from 'tweetnacl';
import { b64, open, relayToken, seal, } from './phone';

const source = readFileSync(new URL('../../public/sw.js', import.meta.url), 'utf8');
const key = new Uint8Array(32).fill(42);
const host = { desktop: 'd_b', device: 'p_b', key: b64(key), via: 'https://relay.example' };
const other = { ...host, desktop: 'd_a', device: 'p_a', key: b64(new Uint8Array(32).fill(1)) };

function setup(preferred?: string, legacy = false) {
  const showNotification = vi.fn();
  const openWindow = vi.fn();
  const events: Record<string, (e: unknown) => void> = {};
  const fetch = vi.fn(async (_url: string, options: RequestInit) => {
    const body = JSON.parse(options.body as string);
    const request = open<{ rid: string }>(key, body.env)!;
    return { ok: true, json: async () => ({ env: seal(key, { rid: request.rid, status: 200, body: { ok: true } }) }) };
  });
  const indexedDB = {
    open: () => {

      const req = { result: { close: () => {}, transaction: () => ({ objectStore: () => ({ get: (key: string) => {
        const get = { result: key === 'phone_language' ? preferred : key === 'phone_hosts' ? (legacy ? undefined : [other, host]) : key === 'device_key' && legacy ? host.key : undefined, onsuccess: () => {} };
        queueMicrotask(() => get.onsuccess());
        return get;
      } }) }) }, onsuccess: () => {} };
      queueMicrotask(() => req.onsuccess());
      return req;
    },
  };
  runInNewContext(source, {
    importScripts: () => {}, indexedDB, crypto: webcrypto, fetch, TextDecoder, TextEncoder, atob, btoa, Uint8Array, AbortSignal,
    self: { nacl, location: { origin: host.via }, navigator: { language: 'en' },
      registration: { showNotification }, clients: { matchAll: async () => [], openWindow },
      addEventListener: (type: string, cb: (e: unknown) => void) => { events[type] = cb; } },
  });
  const emit = async (type: string, event: object) => {
    let task: Promise<unknown> | undefined;
    events[type]({ ...event, waitUntil: (p: Promise<unknown>) => { task = p; } });
    await task;
  };
  return { emit, showNotification, fetch, openWindow };
}
const notice = { kind: 'approval', title: 'Read: file', key: 'claude:s', approval: { id: 'req', ticket: 'one-time' } };

it('decrypts a push from an inactive host and sends the action only to that host using a sealed RPC', async () => {
  const { emit, showNotification, fetch, openWindow } = setup();
  const env = seal(key, { type: 'push', ts: Date.now(), notices: [notice] });
  await emit('push', { data: { json: () => env } });
  const options = showNotification.mock.calls[0][1];
  expect(options.actions.map((a: { action: string }) => a.action)).toEqual(['allow', 'deny']);
  expect(options.data.host).toBe(host.desktop);
  await emit('notificationclick', { action: 'allow', notification: { close: () => {}, data: options.data } });
  expect(fetch).toHaveBeenCalledOnce();
  const [url, init] = fetch.mock.calls[0];
  expect(url).toBe('/v1/rpc/d_b');
  expect((init.headers as Record<string, string>)['X-SeeAgents-Device-Token']).toBe(relayToken(key));
  const payload = JSON.parse(init.body as string);
  expect(payload.device).toBe('p_b');
  expect(open(key, payload.env)).toMatchObject({ method: 'POST', path: '/api/phone/approve', body: { id: 'req', ticket: 'one-time', decision: 'allow' } });
  expect(openWindow).not.toHaveBeenCalled();
});

it('shows no actions for expired tickets or grouped notices and opens the correct host on action failure', async () => {
  const { emit, showNotification, fetch, openWindow } = setup();
  const env = seal(key, { type: 'push', ts: Date.now() - 6 * 60_000, notices: [notice] });
  await emit('push', { data: { json: () => env } });
  const options = showNotification.mock.calls[0][1];
  expect(options.actions).toBeUndefined();
  await emit('notificationclick', { action: 'deny', notification: { close: () => {}, data: options.data } });
  expect(fetch).not.toHaveBeenCalled();
  expect(openWindow).toHaveBeenCalledWith('/?phoneHost=d_b#/?open=claude%3As');
  await emit('push', { data: { json: () => seal(key, { type: 'push', ts: Date.now(), notices: [notice, notice] }) } });
  expect(showNotification.mock.calls[1][1].actions).toBeUndefined();
});

it('uses the saved app language for push actions and generic notices', async () => {
  const { emit, showNotification } = setup('ko');
  const env = seal(key, { type: 'push', ts: Date.now(), notices: [notice] });
  await emit('push', { data: { json: () => env } });
  expect(showNotification.mock.calls[0][1].actions.map((a: { title: string }) => a.title)).toEqual(['허용', '거부']);
  await emit('push', {});
  expect(showNotification.mock.calls[1][1].body).toBe('에이전트가 기다리거나 일을 마쳤습니다.');
});


it('displays a pre-migration push without exposing approval actions or a host route', async () => {
  const { emit, showNotification, fetch, openWindow } = setup('en', true);
  const env = seal(key, { type: 'push', ts: Date.now(), notices: [notice] });
  await emit('push', { data: { json: () => env } });
  const options = showNotification.mock.calls[0][1];
  expect(options.body).toBe(notice.title);
  expect(options.actions).toBeUndefined();
  expect(options.data.host).toBeUndefined();
  await emit('notificationclick', { notification: { close: () => {}, data: options.data } });
  expect(fetch).not.toHaveBeenCalled();
  expect(openWindow).toHaveBeenCalledWith('/#/?open=claude%3As');
});
