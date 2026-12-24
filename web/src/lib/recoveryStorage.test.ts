import { afterEach, expect, it, vi } from 'vitest';

afterEach(() => { vi.unstubAllGlobals(); vi.resetModules(); });

function mockStorage() {
  const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
  const storage = {
    get length() { return rows.size; },
    key: (i: number) => [...rows.keys()][i],
    getItem: (k: string) => rows.get(k) ?? null,
    setItem: (k: string, v: string) => rows.set(k, v),
    removeItem: (k: string) => rows.delete(k),
  };
  vi.stubGlobal('window', {});
  vi.stubGlobal('localStorage', storage);
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
  vi.stubGlobal('fetch', vi.fn(async () => Response.json({key: btoa('X'.repeat(32))})));
  return rows;
}

it('moves only an uncertain send to the server-resolved fork for its receipt', async () => {
  mockStorage();
  const recovery = await import('./recoveryStorage');
  await recovery.prepareRecovery();
  const { createPendingOutbox } = await import('./live');
  const box = createPendingOutbox(true);
  const source = 'codex:source', target = 'codex:fork';
  const old = { kind: 'user', offset: 200, index: 0, text: 'old', file: '', failed: false, timestamp: '' };
  const id = box.add(source, 'fork', 'fork', [old]);
  const pending = box.get()[0];
  const row = { ...pending, key: target, cursor: undefined, resolved: true };
  box.restore([pending], [row]);
  expect(box.get()).toEqual([pending]);
  expect(recovery.readRecoveryRows(source)).toEqual([pending]);
  box.sent(id, source);
  box.restore([pending], [row]);
  expect(box.get()[0]).toMatchObject({ key: source, state: 'sent' });
  expect(recovery.readRecoveryRows(source)).toMatchObject([{ state: 'sent' }]);
  box.uncertain(id);
  box.restore([row]);
  expect(box.get()[0].key).toBe(source);
  box.restore([pending], [row]);
  // A source lookup started before the fork finished and returned last.
  box.restore([pending], [pending]);
  expect(box.get()).toEqual([{ ...row, state: 'unconfirmed' }]);
  expect(recovery.readRecoveryRows(source)).toEqual([]);
  expect(recovery.readRecoveryRows(target)).toMatchObject([{ id, key: target }]);
  box.reconcile(target, [{ ...old, offset: 1, text: 'fork', timestamp: new Date(pending.at).toISOString() }]);
  expect(box.get()).toEqual([]);
  expect(recovery.readRecoveryRows(target)).toEqual([]);
});

it('restores the draft, uploaded image and unresolved sends after a window restart', async () => {
  const rows = mockStorage();
  const session = 'codex:restart';
  const draft = '아직 보내지 않은 초안';
  const body = '전송 확인을 기다리는 메시지';
  const path = '/tmp/fixture-upload.png';
  await (await import('./recoveryStorage')).prepareRecovery();
  (await import('./composerDraft')).saveDraft(session, draft, [{ id: 7, path, preview: 'image-preview' }]);
  const first = (await import('./live')).createPendingOutbox(true);
  const id = first.add(session, body, body, []);
  first.sent(id, session);
  expect([...rows.values()].join('')).not.toContain(body);
  expect([...rows.values()].join('')).not.toContain(path);
  vi.resetModules();
  const recovery = await import('./recoveryStorage');
  await recovery.prepareRecovery();
  expect((await import('./composerDraft')).readDraft(session)).toEqual({ text: draft, images: [{ id: 7, path, preview: '' }] });
  const reopened = (await import('./live')).createPendingOutbox(true);
  const saved = recovery.readRecoveryRows<import('./live').Pending>(session);
  reopened.restore(saved);
  reopened.restore(saved);
  expect(reopened.get()).toHaveLength(1);
  expect(reopened.get()[0]).toMatchObject({ text: body, state: 'unconfirmed' });
});

it('queues a long Unicode message with one encrypted copy and restores the complete prompt', async () => {
  const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
  vi.stubGlobal('window', {});
  vi.stubGlobal('localStorage', {
    get length() { return rows.size; }, key: (i: number) => [...rows.keys()][i],
    getItem: (k: string) => rows.get(k) ?? null, removeItem: (k: string) => rows.delete(k),
    setItem: (k: string, v: string) => { if (v.length > 600_000) throw Error('quota'); rows.set(k,v); },
  });
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
  vi.stubGlobal('fetch', vi.fn(async () => Response.json({ key: btoa('X'.repeat(32)) })));
  await (await import('./recoveryStorage')).prepareRecovery();
  const { enqueue, queueEntries } = await import('./sessionQueue');
  const text = '가나다🙂\n'.repeat(25_000);
  const key = 'codex:long-queue';
  expect(enqueue(key, { kind: 'message', text, payload: { provider: 'codex', session_id: 'long-queue', prompt: text } })).toBeTruthy();
  expect(queueEntries(key)[0]).toMatchObject({ text, payload: { prompt: text } });
});

it('says what is only in memory, and saves it once that is possible', async () => {
  vi.useFakeTimers();
  try {
    const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
    let full = false;
    let key: string | undefined;
    vi.stubGlobal('window', {});
    vi.stubGlobal('localStorage', {
      getItem: (k: string) => rows.get(k) ?? null, removeItem: (k: string) => rows.delete(k),
      setItem: (k: string, v: string) => { if (full) throw Error('quota'); rows.set(k, v); },
    });
    vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
    vi.stubGlobal('fetch', vi.fn(async () => key ? Response.json({ key }) : new Response(null, { status: 500 })));
    const storage = await import('./recoveryStorage');
    const asked = storage.prepareRecovery();
    storage.saveValue('draft:a', 'early');
    expect(storage.isUnsaved('draft:a')).toBe(false);
    // Asked in vain: closing the app now would lose it, and the screen says so.
    await asked;
    expect(storage.isUnsaved('draft:a')).toBe(true);
    // Still so while it is asked again. The key comes after all: saved.
    await vi.advanceTimersByTimeAsync(3000 * 60);
    expect(storage.isUnsaved('draft:a')).toBe(true);
    key = btoa('X'.repeat(32));
    await storage.prepareRecovery();
    expect(storage.isUnsaved('draft:a')).toBe(false);
    expect(storage.savedValue('draft:a')).toBe('early');
    full = true;
    expect(storage.saveValue('draft:a', 'later')).toBe(false);
    expect(storage.isUnsaved('draft:a')).toBe(true);
    full = false;
    storage.saveValue('draft:a', 'later');
    expect(storage.isUnsaved('draft:a')).toBe(false);
  } finally { vi.useRealTimers(); }
});

it('makes receipt ids that carry their time', async () => {
  const { newReceiptId } = await import('./recoveryStorage');
  const before = Date.now();
  const id = newReceiptId();
  expect(id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  const at = parseInt(id.replace(/-/g, '').slice(0, 12), 16);
  expect(at).toBeGreaterThanOrEqual(before);
  expect(at).toBeLessThanOrEqual(Date.now());
  expect(newReceiptId()).not.toBe(id);
});
