import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createElement } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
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
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); vi.resetModules(); });

async function newSession(created?: { path: string }) {
  const before = await open();
  const options = {
    configuring: false, cwd: '/saved', provider: 'claude', choice: { model: 'opus', effort: 'high', fast: '' },
    picked: { mode: 'plan' }, account: 'work', useWorktree: true, branch: 'feature', base: 'main', created: created ?? null,
  };
  before.saveDraft('draft:a', 'saved message', [{ id: 1, path: '/saved.png', preview: '' }]);
  before.saveValue('options:draft:a', options);
  key = undefined;
  const app = await open();
  const { NewSessionPane } = await import('../components/NewSessionDialog');
  const { FolderField } = await import('../components/SessionFields');
  const { api } = await import('../api');
  vi.spyOn(await import('../components/AccountProfile'), 'useReadyAccounts').mockReturnValue([]);
  vi.spyOn(api, 'getPermissionModes').mockResolvedValue({
    claude: [{ id: 'mode', options: [{ id: 'plan', label: 'Plan' }] }], codex: [], antigravity: [],
  } as never);
  vi.spyOn(api, 'getWorktrees').mockResolvedValue({ branches: ['main'] } as never);
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const onOpen = vi.fn();
  let view!: ReactTestRenderer;
  await act(async () => {
    view = create(createElement(NewSessionPane, { draftId: 'draft:a', folders: ['/recent'], focused: false,
      initialProvider: 'codex', onClose: vi.fn(), onOpen }));
  });
  const box = () => view.root.findByType('textarea').props;
  const folder = () => view.root.findByType(FolderField).props;
  const type = () => act(async () => box().onChange({ target: { value: 'typing' } }));
  return { app, options, box, folder, view, api, type, onOpen };
}

it.each([false, true])('restores the new-session options with the message (edited folder: %s)', async edited => {
  const { app, options, box, folder, view, type } = await newSession(edited ? { path: '/saved/worktree' } : undefined);
  if (edited) {
    await type();
    await act(async () => folder().onChange('/chosen'));
  }
  await act(app.come);
  expect(box().value).toBe(edited ? 'typing\n\nsaved message' : 'saved message');
  const cwd = edited ? '/chosen' : options.cwd;
  expect(folder().value).toBe(cwd);
  expect(app.savedValue('options:draft:a')).toMatchObject({ ...options, configuring: true, cwd, base: edited ? '' : 'main', created: null });
  await act(async () => view.unmount());
});

it('keeps an edited effort and restores the other choices for that provider', async () => {
  const { app, view, options } = await newSession();
  const { ProviderField, ModelFields } = await import('../components/SessionFields');
  await act(async () => view.root.findByType(ProviderField).props.onChange('claude'));
  await act(async () => view.root.findByType(ModelFields).props.onChange({ effort: 'low' }));
  await act(app.come);
  expect(view.root.findByType(ModelFields).props).toMatchObject({ ...options.choice, effort: 'low' });
  await act(async () => view.unmount());
});

it.each([true, false])('recovers the unsent draft when an in-flight start settles (success: %s)', async success => {
  const { app, box, folder, view, api, type, onOpen } = await newSession();
  await type();
  let finish!: () => void;
  vi.spyOn(api, 'newSession').mockReturnValue(new Promise((resolve, reject) => {
    finish = () => success ? resolve({ ok: true, session_id: 'sent' } as never) : reject(new Error('offline'));
  }));
  await act(async () => { view.root.findByProps({ 'data-start': true }).props.onClick(); });
  expect(api.newSession).toHaveBeenCalledWith(expect.objectContaining({ cwd: '/recent', prompt: 'typing' }));
  await act(app.come);
  expect(box().value).toBe('typing');
  expect(folder().value).toBe('/recent');
  await act(async () => finish());
  const remaining = success ? 'saved message' : 'typing\n\nsaved message';
  expect(app.readDraft('draft:a')?.text).toBe(remaining);
  expect(box().value).toBe(remaining);
  expect(view.root.findByType((await import('../components/MessageImages')).DraftAttachments).props.images)
    .toEqual([{ id: 1, path: '/saved.png', preview: '' }]);
  expect(folder().value).toBe('/saved');
  expect(onOpen).not.toHaveBeenCalled();
  await act(async () => view.unmount());
});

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
