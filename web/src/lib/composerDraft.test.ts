import { afterEach, describe, expect, it, vi } from 'vitest';
import { freshInsert, readDraft, saveDraft } from './composerDraft';

describe('composer drafts', () => {
  it('keeps a draft and its uploaded images per session until it is emptied', () => {
    const uploaded = { id: 1, path: '/tmp/a.png', preview: 'data:a' };
    const pending = { id: 2, path: '', preview: '' };
    saveDraft('claude:a', 'half written', [uploaded, pending]);
    saveDraft('codex:b', 'other', []);
    expect(readDraft('claude:a')).toEqual({ text: 'half written', images: [uploaded] });
    expect(readDraft('codex:b')?.text).toBe('other');

    saveDraft('claude:a', '', [uploaded]);
    expect(readDraft('claude:a')).toEqual({ text: '', images: [uploaded] });
    saveDraft('claude:a', '', [pending]);
    expect(readDraft('claude:a')).toBeUndefined();
    expect(readDraft('codex:b')?.text).toBe('other');
  });

  it('runs a composer insert once, not again when the composer mounts anew', () => {
    // Mounted with the pane's last insert (seq 3) already handled by the previous composer.
    expect(freshInsert(3, 3)).toBe(false);
    expect(freshInsert(4, 3)).toBe(true);
    expect(freshInsert(1, undefined)).toBe(true);
    expect(freshInsert(undefined, undefined)).toBe(false);
  });
});

it('keeps the saved copy when the session it moves to cannot save it', async () => {
  const storage = await import('./recoveryStorage');
  const { moveDraft, readDraft, saveDraft } = await import('./composerDraft');
  saveDraft('claude:full', 'long text', []);
  const write = vi.spyOn(storage, 'saveValue').mockReturnValue(false);
  try { moveDraft('claude:full', 'codex:full'); } finally { write.mockRestore(); }
  expect(readDraft('codex:full')?.text).toBe('long text');
  expect(readDraft('claude:full')?.text).toBe('long text');
});

it('goes on in the session a conversation was handed to', async () => {
  const { moveDraft, readDraft, saveDraft } = await import('./composerDraft');
  const image = (path: string) => ({ id: 1, path, preview: '' });
  saveDraft('claude:old', 'and also this', [image('/a.png')]);
  saveDraft('codex:new', 'first', [image('/b.png')]);
  moveDraft('claude:old', 'codex:new');
  expect(readDraft('claude:old')).toBeUndefined();
  expect(readDraft('codex:new')).toEqual({ text: 'first\n\nand also this', images: [image('/b.png'), { ...image('/a.png'), id: 2 }] });
  saveDraft('claude:typed', '/handoff codex', []);
  moveDraft('claude:typed', 'codex:other');
  expect(readDraft('codex:other')).toBeUndefined();
});

it('never makes a draft part of a shell command', async () => {
  const { moveDraft, readDraft, saveDraft } = await import('./composerDraft');
  saveDraft('claude:shell', 'git status', []);
  saveDraft('codex:shell', '!pwd', []);
  expect(moveDraft('claude:shell', 'codex:shell')).toBe(true);
  // The composer runs what starts with `!`.
  expect(readDraft('codex:shell')?.text).toBe('\n!pwd\n\ngit status');
  saveDraft('claude:shell', '!ls', []);
  saveDraft('codex:shell', '', []);
  moveDraft('claude:shell', 'codex:shell');
  expect(readDraft('codex:shell')?.text).toBe('!ls');
});

describe('two windows', () => {
  afterEach(() => { vi.unstubAllGlobals(); vi.resetModules(); });

  /** Windows of one app: their own memory, one storage, and its events for the others. */
  async function windows() {
    const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
    const listeners = new Set<(e: { key: string }) => void>();
    const open = async () => {
      vi.resetModules();
      const heard: string[] = [];
      vi.stubGlobal('window', {
        addEventListener: (_: string, f: (e: { key: string }) => void) => listeners.add(f),
        removeEventListener: (_: string, f: (e: { key: string }) => void) => listeners.delete(f),
      });
      vi.stubGlobal('localStorage', {
        getItem: (k: string) => rows.get(k) ?? null, removeItem: (k: string) => rows.delete(k),
        setItem: (k: string, v: string) => rows.set(k, v),
      });
      vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
      vi.stubGlobal('fetch', vi.fn(async () => Response.json({ key: btoa('X'.repeat(32)) })));
      await (await import('./recoveryStorage')).prepareRecovery();
      return { ...(await import('./composerDraft')), storage: await import('./recoveryStorage'), heard };
    };
    const [one, two] = [await open(), await open()];
    const tell = (key: string) => { for (const f of listeners) f({ key: one.storage.savedValueKey('draft:' + key)! }); };
    return { one, two, tell };
  }

  it('moves a draft once, though both had it open', async () => {
    const { one, two } = await windows();
    one.saveDraft('claude:a', 'half written', []);
    expect(two.readDraft('claude:a')?.text).toBe('half written');
    one.moveDraft('claude:a', 'codex:b');
    two.moveDraft('claude:a', 'codex:b');
    expect(two.readDraft('codex:b')?.text).toBe('half written');
    expect(one.readDraft('codex:b')?.text).toBe('half written');
    expect(two.readDraft('claude:a')).toBeUndefined();
  });

  it('is not added twice when the app closed before the first copy was gone', async () => {
    const { one, two } = await windows();
    one.saveDraft('claude:a', 'half written', []);
    one.moveDraft('claude:a', 'codex:b');
    one.saveDraft('claude:a', 'half written', []);
    expect(two.moveDraft('claude:a', 'codex:b')).toBe(true);
    expect(two.readDraft('codex:b')?.text).toBe('half written');
    expect(two.readDraft('claude:a')).toBeUndefined();
  });

  it('puts it behind what an open composer holds, here and in the other window', async () => {
    const { one, two, tell } = await windows();
    one.saveDraft('claude:a', 'more', [{ id: 1, path: '/a.png', preview: 'data:a' }]);
    const [here, there] = [vi.fn(), vi.fn()];
    one.watchDraft('codex:b', here);
    const stop = two.watchDraft('codex:b', there);
    one.moveDraft('claude:a', 'codex:b');
    tell('codex:b'); tell('codex:b');
    expect(here.mock.calls[0][0]).toMatchObject({ text: 'more', images: [{ path: '/a.png', preview: 'data:a' }] });
    expect(there.mock.calls.filter(([d]) => d.text === 'more')).toHaveLength(1);
    stop();
    tell('codex:b');
    expect(there).toHaveBeenCalledOnce();
  });
});
