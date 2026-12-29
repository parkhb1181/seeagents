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

it('never makes a message copied back into the box part of a shell command', async () => {
  const { joinMoved } = await import('./composerDraft');
  expect(joinMoved('!pwd', 'git status').startsWith('!')).toBe(false);
  expect(joinMoved('', '!ls')).toBe('!ls');
  expect(joinMoved('note', 'git status')).toBe('note\n\ngit status');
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

  it('brings every draft to the other window when two came before it looked', async () => {
    const { one, two, tell } = await windows();
    const [here, there] = [vi.fn(), vi.fn()];
    one.watchDraft('codex:c', here);
    two.watchDraft('codex:c', there);
    one.saveDraft('claude:a', 'first', []);
    one.saveDraft('codex:b', 'second', []);
    one.moveDraft('claude:a', 'codex:c');
    one.moveDraft('codex:b', 'codex:c');
    tell('codex:c'); tell('codex:c');
    expect(there.mock.calls.map(([d]) => d.text)).toEqual(['first', 'second']);
    expect(here.mock.calls.map(([d]) => d.text)).toEqual(['first', 'second']);
  });

  it('still reaches the other window when this one saved the draft again before it looked', async () => {
    const { one, two, tell } = await windows();
    const there = vi.fn();
    two.watchDraft('codex:b', there);
    // As an open composer does: its own image objects, and then more text.
    const stop = one.watchDraft('codex:b', ({ text, images }) => {
      const own = images.map(image => ({ ...image, id: 9 }));
      one.saveDraft('codex:b', text, own);
      one.saveDraft('codex:b', text + '!', own);
    });
    one.saveDraft('claude:a', 'look', [{ id: 1, path: '/a.png', preview: 'data:a' }]);
    one.moveDraft('claude:a', 'codex:b');
    tell('codex:b'); tell('codex:b');
    expect(there).toHaveBeenCalledOnce();
    expect(there.mock.calls[0][0]).toMatchObject({ text: 'look', images: [{ path: '/a.png' }] });
    stop();
    // Not for good: the same text from the same session may come again.
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 60_000);
    try { one.saveDraft('codex:b', 'edited', []); } finally { vi.restoreAllMocks(); }
    one.saveDraft('claude:a', 'look', [{ id: 1, path: '/a.png', preview: '' }]);
    one.moveDraft('claude:a', 'codex:b');
    expect(two.readDraft('codex:b')?.text).toContain('edited');
    expect(two.readDraft('codex:b')?.text).toContain('look');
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

it('tells another window that its draft was sent, but leaves one edited there', async () => {
  vi.stubGlobal('window', new EventTarget());
  const here = await import('./composerDraft');
  vi.resetModules();
  const there = await import('./composerDraft');
  const settled = () => new Promise(resolve => setTimeout(resolve, 50));
  const gone = vi.fn();
  const stop = [there.watchDraft('claude:edited', vi.fn(), vi.fn()), here.watchDraft('claude:twice', vi.fn(), gone), here.watchDraft('claude:edited', vi.fn(), gone)];
  try {
    here.saveDraft('claude:twice', 'once only', []);
    there.saveDraft('claude:twice', 'once only', []);
    there.saveDraft('claude:twice', '', []);
    await settled();
    expect(gone).toHaveBeenCalledExactlyOnceWith({ text: 'once only', images: [] });
    expect(here.readDraft('claude:twice')).toBeUndefined();

    there.saveDraft('claude:edited', 'old copy', []);
    here.saveDraft('claude:edited', 'old copy, and more', []);
    // Sent there: it looks at the store first, which has the newer text.
    there.readDraft('claude:edited');
    there.saveDraft('claude:edited', '', []);
    await settled();
    expect(gone).toHaveBeenCalledOnce();
    expect(here.readDraft('claude:edited')?.text).toBe('old copy, and more');
  } finally { stop.forEach(end => end()); vi.unstubAllGlobals(); }
});

it('leaves a newer draft another window stored when the older copy is sent', async () => {
  const storage = await import('./recoveryStorage');
  const { readDraft, saveDraft, watchDraft } = await import('./composerDraft');
  vi.stubGlobal('window', new EventTarget());
  saveDraft('claude:older', 'older', []);
  const stop = watchDraft('claude:older', vi.fn(), vi.fn());
  try {
    const read = vi.spyOn(storage, 'savedValue').mockReturnValue({ text: 'older, and more', images: [] });
    const write = vi.spyOn(storage, 'saveValue');
    saveDraft('claude:older', '', []);
    saveDraft('claude:older', '', []);
    expect(write).not.toHaveBeenCalled();
    expect(readDraft('claude:older')?.text).toBe('older, and more');
    read.mockRestore();
    write.mockRestore();
  } finally { stop(); vi.unstubAllGlobals(); }
});

it('does not write over a newer stored draft when another window sends the older one', async () => {
  vi.stubGlobal('window', new EventTarget());
  const rows = new Map<string, unknown>();
  const slot = 'draft:claude:three';
  const fake = async (original: () => Promise<object>) => ({ ...await original(),
    savedValue: (k: string) => rows.get(k), savedValueKey: (k: string) => k, isUnsaved: () => false,
    saveValue: (k: string, v?: unknown) => { if (v === undefined) rows.delete(k); else rows.set(k, v); return true; } });
  vi.doMock('./recoveryStorage', fake);
  vi.resetModules();
  const sender = await import('./composerDraft');
  vi.resetModules();
  const other = await import('./composerDraft');
  const gone = vi.fn();
  const stop = [sender.watchDraft('claude:three', vi.fn(), vi.fn()), other.watchDraft('claude:three', vi.fn(), gone)];
  const settled = () => new Promise(resolve => setTimeout(resolve, 50));
  try {
    sender.saveDraft('claude:three', 'one', []);
    other.saveDraft('claude:three', 'one two', []);
    // A third window saved this last and was closed.
    rows.set(slot, { text: 'one two three', images: [] });
    sender.saveDraft('claude:three', '', []);
    await settled();
    expect(rows.get(slot)).toMatchObject({ text: 'one two three' });

    // Only the sent text was stored: what is written here is stored in its place.
    sender.saveDraft('claude:three', 'four', []);
    other.saveDraft('claude:three', 'four five', []);
    rows.set(slot, { text: 'four', images: [] });
    sender.saveDraft('claude:three', '', []);
    await settled();
    expect(rows.get(slot)).toMatchObject({ text: 'four five' });

    // Shown there while it was still being written here: only what was sent goes.
    other.saveDraft('claude:three', '', []);
    await settled();
    sender.saveDraft('claude:three', 'ship', []);
    // Its box opens now.
    stop.pop()!();
    other.readDraft('claude:three');
    stop.push(other.watchDraft('claude:three', vi.fn(), gone));
    other.saveDraft('claude:three', 'ship', []);
    sender.saveDraft('claude:three', 'ship today', []);
    sender.draftSent('claude:three', 'ship today', []);
    await settled();
    expect(rows.get(slot)).toMatchObject({ text: 'ship' });
    sender.saveDraft('claude:three', 'ship', []);
    sender.draftSent('claude:three', 'ship', []);
    await settled();
    expect(gone).toHaveBeenLastCalledWith({ text: 'ship', images: [] });
    expect(rows.get(slot)).toBeUndefined();

    // An image attached in the other window was not in what was sent here.
    const image = (path: string) => ({ id: 1, path, preview: '' });
    sender.saveDraft('claude:three', '', [image('/a.png')]);
    other.saveDraft('claude:three', '', [image('/b.png')]);
    sender.draftSent('claude:three', '', [image('/a.png')]);
    sender.saveDraft('claude:three', '', []);
    await settled();
    expect(gone).toHaveBeenLastCalledWith({ text: '', images: [] });
    expect(rows.get(slot)).toMatchObject({ text: '', images: [{ path: '/b.png' }] });

    // Edited there back to something once written here: it is that window's own.
    rows.delete(slot);
    for (const text of ['fix tests', 'fix tests now']) sender.saveDraft('claude:three', text, []);
    other.saveDraft('claude:three', 'fix tests now', []);
    sender.saveDraft('claude:three', 'update docs', []);
    other.saveDraft('claude:three', 'fix tests', []);
    gone.mockClear();
    sender.draftSent('claude:three', 'update docs', []);
    sender.saveDraft('claude:three', '', []);
    await settled();
    expect(gone).not.toHaveBeenCalled();
    expect(rows.get(slot)).toMatchObject({ text: 'fix tests' });

    // Written on in the other window and sent there: the start of it is not what was sent, and stays.
    other.saveDraft('claude:three', '', []);
    await settled();
    rows.delete(slot);
    sender.saveDraft('claude:three', 'fix it', []);
    stop.pop()!();
    other.readDraft('claude:three');
    stop.push(other.watchDraft('claude:three', vi.fn(), gone));
    other.saveDraft('claude:three', 'fix it today', []);
    // A command typed over the draft was sent here: the newer text stays stored.
    sender.draftSent('claude:three', '/check', []);
    sender.saveDraft('claude:three', 'fix it', []);
    expect(rows.get(slot)).toMatchObject({ text: 'fix it today' });
    gone.mockClear();
    other.draftSent('claude:three', 'fix it today', []);
    await settled();
    expect(gone).not.toHaveBeenCalled();
    expect(rows.get(slot)).toMatchObject({ text: 'fix it' });

    // The same words again later are a draft of their own.
    sender.saveDraft('claude:three', 'fix it', []);
    other.saveDraft('claude:three', 'unrelated', []);
    other.draftSent('claude:three', 'unrelated', []);
    await settled();
    expect(gone).not.toHaveBeenCalled();
    expect(rows.get(slot)).toMatchObject({ text: 'fix it' });

    // A command queued here took the image along; notes added elsewhere stay.
    sender.saveDraft('claude:three', 'fix it', [image('/x.png')]);
    rows.set(slot, { by: 'closed', text: 'fix it, with notes', images: [] });
    sender.saveDraft('claude:three', 'fix it', []);
    expect(rows.get(slot)).toMatchObject({ text: 'fix it, with notes' });

    // So does an image added elsewhere to the same words.
    sender.saveDraft('claude:three', 'fix it too', [image('/x.png')]);
    rows.set(slot, { by: 'closed', text: 'fix it too', images: [image('/x.png'), image('/y.png')] });
    sender.saveDraft('claude:three', 'fix it too', []);
    expect((rows.get(slot) as { images: { path: string }[] }).images.map(i => i.path)).toContain('/y.png');
    rows.delete(slot);

    // Opened again here with its image, then another text is sent from the other window.
    sender.saveDraft('claude:three', 'draft', [image('/x.png')]);
    stop.shift()!();
    sender.readDraft('claude:three');
    const kept = vi.fn();
    stop.unshift(sender.watchDraft('claude:three', vi.fn(), kept));
    other.saveDraft('claude:three', 'review', []);
    other.draftSent('claude:three', 'review', []);
    await settled();
    expect(kept).not.toHaveBeenCalled();
    expect(rows.get(slot)).toMatchObject({ text: 'draft', images: [{ path: '/x.png' }] });

    // One of two images removed here while the other window added its own.
    sender.saveDraft('claude:three', 'draft', [image('/x.png'), image('/z.png')]);
    rows.set(slot, { by: 'other', text: 'draft', images: [image('/x.png'), image('/y.png')] });
    sender.saveDraft('claude:three', 'draft', [image('/z.png')]);
    expect((rows.get(slot) as { images: { path: string }[] }).images.map(i => i.path)).toContain('/z.png');

    // The other window's draft lacks the text here: removing the image keeps the text.
    sender.saveDraft('claude:three', 'private notes', [image('/x.png')]);
    rows.set(slot, { by: 'other', text: '', images: [image('/x.png')] });
    sender.saveDraft('claude:three', 'private notes', []);
    expect(rows.get(slot)).toMatchObject({ text: 'private notes' });

    // An image added to an older copy there, and a newer draft stored by a closed window.
    other.saveDraft('claude:three', '', []);
    await settled();
    rows.delete(slot);
    sender.saveDraft('claude:three', 'review', []);
    other.saveDraft('claude:three', 'review', [image('/c.png')]);
    sender.saveDraft('claude:three', 'review it', []);
    rows.set(slot, { by: 'closed', text: 'another', images: [] });
    sender.draftSent('claude:three', 'review it', []);
    sender.saveDraft('claude:three', '', []);
    await settled();
    expect(gone).not.toHaveBeenCalled();
    expect(rows.get(slot)).toMatchObject({ text: 'another' });
  } finally { stop.forEach(end => end()); vi.doUnmock('./recoveryStorage'); vi.resetModules(); vi.unstubAllGlobals(); }
});
