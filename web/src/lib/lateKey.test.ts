import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { LineNote } from './diff';

const rows = new Map<string, string>();
let key: string | undefined;
/** The app opened anew, before (or after) the server hands out the key. */
async function open() {
  vi.resetModules();
  vi.stubGlobal('window', { addEventListener: () => {}, removeEventListener: () => {} });
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => rows.get(k) ?? null, removeItem: (k: string) => rows.delete(k), setItem: (k: string, v: string) => rows.set(k, v),
  });
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
  vi.stubGlobal('fetch', vi.fn(async () => key ? Response.json({ key }) : new Response(null, { status: 500 })));
  const [storage, drafts, notes] = [await import('./recoveryStorage'), await import('./composerDraft'), await import('./reviewNotes')];
  await storage.prepareRecovery();
  return { ...storage, ...drafts, ...notes, come: () => { key = btoa('X'.repeat(32)); return storage.prepareRecovery(); } };
}
beforeEach(() => { vi.useFakeTimers(); rows.clear(); rows.set('seeagents.apiToken', 'fixture-login'); key = btoa('X'.repeat(32)); });
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); vi.resetModules(); });

it('shows the saved draft in a box that opened empty', async () => {
  (await open()).saveDraft('claude:a', 'long draft', [{ id: 1, path: '/a.png', preview: '' }]);
  key = undefined;
  const app = await open();
  const add = vi.fn();
  app.watchDraft('claude:a', add);
  expect(app.readDraft('claude:a')).toBeUndefined();
  await app.come();
  expect(add).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text: 'long draft', images: [expect.objectContaining({ path: '/a.png' })] }));
  expect(app.readDraft('claude:a')?.text).toBe('long draft');
});

it('keeps the saved draft and what was written before the key came, in an open box or not', async () => {
  const before = await open();
  before.saveDraft('claude:a', 'long draft', []);
  before.saveDraft('claude:b', '!rm x', []);
  key = undefined;
  const app = await open();
  const add = vi.fn();
  app.watchDraft('claude:a', add);
  app.saveDraft('claude:a', 'new', []);
  app.saveDraft('claude:b', '!ls', []);
  await app.come();
  expect(add).toHaveBeenCalledOnce();
  expect(app.isUnsaved('draft:claude:a')).toBe(false);
  // After a restart too; never as one shell command.
  const after = await open();
  expect(after.readDraft('claude:a')?.text).toBe('new\n\nlong draft');
  expect(after.readDraft('claude:b')?.text).toBe('\n!ls\n\n!rm x');
});

it('adds nothing when only this window had a draft', async () => {
  key = undefined;
  const app = await open();
  const add = vi.fn();
  app.watchDraft('claude:a', add);
  app.saveDraft('claude:a', 'new', []);
  await app.come();
  expect(add).not.toHaveBeenCalled();
  expect((await open()).readDraft('claude:a')?.text).toBe('new');
});

it('joins review notes made before the key came with the saved ones', async () => {
  const note = (line: number, text: string): LineNote => ({ path: 'a.ts', line, removed: false, code: 'x', note: text });
  (await open()).saveNotes('claude:a', new Map([['a.ts:1', note(1, 'old')], ['a.ts:2', note(2, 'also')]]));
  key = undefined;
  const app = await open();
  app.saveNotes('claude:a', new Map([['a.ts:1', note(1, 'new')]]));
  await app.come();
  const texts = [...(await open()).readNotes('claude:a').values()].map(n => n.note);
  expect(texts).toEqual(['old\n\nnew', 'also']);
});
