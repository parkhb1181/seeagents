import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api } from '../api';
import * as app from '../state/app';
import { DEFAULT_SETTINGS } from '../state/defaults';
import { readDraft, saveDraft } from '../lib/composerDraft';
import { prepareRecovery, savedValue, saveValue } from '../lib/recoveryStorage';
import { enqueue } from '../lib/sessionQueue';
import { allSessions, sessionKey } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import type { PaneRef } from '../types';
import { Workspace } from './Workspace';
import '../components/NewSessionDialog';

vi.mock('react-dom', async importOriginal => ({ ...await importOriginal<object>(), createPortal: (children: unknown) => children }));
vi.mock('../components/Pane', () => ({ Pane: ({ paneRef, index, jumpTo, onJumped }: { paneRef: { id: string }; index: number; jumpTo?: unknown; onJumped?: () => void }) =>
  <section className="pane" data-pane={index} data-id={paneRef.id} data-jump={jumpTo ? JSON.stringify(jumpTo) : undefined} onBlur={onJumped} /> }));
let openHit: (ref: PaneRef, message?: string) => void;
vi.mock('../components/Library', () => ({ LibraryPanel: ({ onOpenSession }: { onOpenSession: typeof openHit }) => {
  openHit = onOpenSession;
  return null;
} }));
vi.mock('../components/Phone', () => ({ ApprovalsBar: () => null }));

let view: ReactTestRenderer;
let focusSection: ReturnType<typeof vi.fn>;
const data = buildBoard();
const done = allSessions(data).find(s => s.status === 'done')!;
data.groups = { running: [], needs: [], failed: [], stopped: [], unknown: [], done: [done] };
const setup = { sources: [], copy: [], run: [], trusted: false, error: null };

/** What lies under the pointer. */
let under: { closest: (selector: string) => unknown }[] = [];
beforeEach(async () => {
  focusSection = vi.fn();
  const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
  const element = { focus() {}, style: {} };
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('localStorage', {
    get length() { return rows.size; }, key: (i: number) => [...rows.keys()][i] ?? null,
    getItem: (k: string) => rows.get(k) ?? null, setItem: (k: string, v: string) => { rows.set(k, v); }, removeItem: (k: string) => { rows.delete(k); },
  });
  vi.stubGlobal('window', Object.assign(new EventTarget(), {
    innerWidth: 900, innerHeight: 600, setTimeout, clearTimeout, setInterval, clearInterval, matchMedia: () => ({ matches: false }),
  }));
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
  vi.stubGlobal('navigator', {});
  vi.stubGlobal('history', { replaceState() {} });
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }));
  vi.stubGlobal('requestAnimationFrame', (run: () => void) => { run(); return 0; });
  vi.stubGlobal('cancelAnimationFrame', () => {});
  vi.stubGlobal('document', Object.assign(new EventTarget(), {
    elementsFromPoint: () => under, hidden: false, visibilityState: 'visible', hasFocus: () => true, documentElement: new EventTarget(), activeElement: null,
    createElement: () => ({ style: {}, remove: vi.fn(), addEventListener() {} }), getElementById: () => ({ appendChild() {} }),
    querySelector: (selector: string) => {
      const index = /^\[data-pane="(\d)"\]$/.exec(selector)?.[1];
      return index !== undefined && view.root.findAll(n => n.type === 'section' && n.props['data-pane'] === Number(index)).length
        ? { ...element, focus: focusSection } : null;
    },
  }));
  vi.stubGlobal('fetch', vi.fn(async (url: string) => String(url).endsWith('/chat-recovery/key')
    ? Response.json({ key: btoa('X'.repeat(32)) }) : Response.json({ error: 'not_found' }, { status: 404 })));
  await prepareRecovery();
  vi.spyOn(api, 'conversationLinks').mockResolvedValue([]);
  vi.spyOn(api, 'getProfiles').mockResolvedValue([]);
  vi.spyOn(api, 'getApprovals').mockResolvedValue([]);
  vi.spyOn(api, 'getWorktrees').mockResolvedValue({ root: '/w', base: null, branches: [], worktrees: [], setup });
  vi.spyOn(api, 'getPermissionModes').mockResolvedValue({ claude: [{ id: 'mode', label: 'Mode', default: 'ask', options: [{ id: 'ask', label: 'Ask' }] }], codex: [], antigravity: [] } as never);
  vi.spyOn(app, 'useData').mockReturnValue({ board: { data, refresh: vi.fn() }, dashboard: {} } as unknown as ReturnType<typeof app.useData>);
  vi.spyOn(app, 'useBoard').mockReturnValue(app.useData().board);
  vi.spyOn(app, 'useDashboard').mockReturnValue(app.useData().dashboard);
  vi.spyOn(app, 'useSessionMeta').mockReturnValue({ meta: {}, baseline: '2000-01-01T00:00:00Z', update: vi.fn(), updateMany: vi.fn() });
});
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function open(id: string, provider: 'claude' | 'codex' = 'claude') {
  const settings = { ...DEFAULT_SETTINGS, layout: { ...DEFAULT_SETTINGS.layout, panes: [{ provider, id }] } };
  const useSettings = app.useSettings;
  vi.spyOn(app, 'useSettings').mockImplementation(() => ({ ...useSettings(), settings, loaded: true }));
  const box = { left: 0, top: 0, right: 900, bottom: 600, width: 900, height: 600 };
  const strip = {
    clientWidth: 900, querySelector: () => null, getBoundingClientRect: () => box,
    // One pane fills the strip in these tests.
    querySelectorAll: (selector: string) => selector !== '.pane[data-pane]' ? [] : view.root
      .findAll(n => n.type === 'section' && n.props['data-pane'] !== undefined && String(n.props.className).split(' ').includes('pane'))
      .map(n => ({ dataset: { pane: String(n.props['data-pane']) }, getBoundingClientRect: () => box })),
  };
  await act(async () => {
    view = create(<Workspace openParam={null} />, { createNodeMock: el =>
      (el.props as { className?: string }).className === 'panes' ? strip : { focus() {}, style: {}, querySelector: () => null, querySelectorAll: () => [], getBoundingClientRect: () => box, addEventListener() {}, removeEventListener() {} } });
  });
}

async function dropInTheMiddle() {
  const mouse = (type: string, x: number, y: number) => Object.assign(new Event(type), { clientX: x, clientY: y, screenX: x, screenY: y });
  await act(async () => view.root.findByProps({ 'data-session-key': sessionKey(done) }).props.onMouseDown({ button: 0, clientX: 0, clientY: 0 }));
  await act(async () => { window.dispatchEvent(mouse('mousemove', 450, 300)); });
  await act(async () => { window.dispatchEvent(mouse('mouseup', 450, 300)); });
}
const sessionShown = () => view.root.findAllByProps({ 'data-id': done.id }).length > 0;
const draftShown = () => view.root.findAllByType('textarea').length > 0;

const WORK = ['text', 'attachment', 'worktree', 'making a worktree'];
let drafts = 0;
/** Shows a new session that holds this kind of work. */
async function openWith(kind: string) {
  const id = `draft:${kind} ${++drafts}`;
  if (kind === 'text') saveDraft(id, 'unfinished', []);
  if (kind === 'attachment') saveDraft(id, '', [{ id: 1, path: '/saved.png', preview: '' }]);
  if (kind === 'worktree') saveValue('options:' + id, { provider: 'claude', cwd: '/w', useWorktree: true, configuring: true, choice: {}, created: { path: '/topic', branch: 'topic', copied: [], skipped: [], setup } });
  if (kind === 'making a worktree') {
    saveValue('options:' + id, { provider: 'claude', cwd: '/w', useWorktree: true, branch: 'topic', configuring: true, choice: {} });
    vi.spyOn(api, 'createWorktree').mockReturnValue(new Promise(() => {}));
  }
  await open(id);
  if (kind === 'making a worktree') {
    await act(async () => { view.root.findByProps({ 'data-start': true }).props.onClick(); });
    expect(api.createWorktree).toHaveBeenCalledOnce();
  }
  return id;
}
const click = () => act(async () => view.root.findByProps({ 'data-session-key': sessionKey(done) }).props.onClick({}));
const follow = () => act(async () => view.update(<Workspace openParam={sessionKey(done)} />));

it.each([['dropped', dropInTheMiddle], ['clicked', click], ['linked', follow]] as const)('puts a %s session in the place of an empty new session', async (_, show) => {
  await open('draft:empty');
  expect(draftShown()).toBe(true);
  await show();
  expect(sessionShown()).toBe(true);
  expect(draftShown()).toBe(false);
});

it('puts a dropped session beside one whose messages still wait to be sent', async () => {
  await open('waiting', 'codex');
  enqueue('codex:waiting', { kind: 'message', text: 'later', payload: { provider: 'codex', session_id: 'waiting', cwd: '/w', prompt: 'later' } });
  await dropInTheMiddle();
  expect(sessionShown()).toBe(true);
  expect(view.root.findAllByProps({ 'data-id': 'waiting' }).length).toBeGreaterThan(0);
});

it('leaves the panes alone when the list over them is where it is dropped', async () => {
  await open('draft:covered');
  under = [{ closest: selector => selector === '.sidebar' ? {} : null }];
  try { await dropInTheMiddle(); } finally { under = []; }
  expect(sessionShown()).toBe(false);
  expect(draftShown()).toBe(true);
});

it.each(WORK.flatMap(kind => ([['dropped', dropInTheMiddle], ['clicked', click], ['linked', follow]] as const).map(([how, show]) => [how, kind, show] as const)))('puts a %s session beside a new session with %s', async (_, kind, show) => {
  const id = await openWith(kind);
  await show();
  expect(sessionShown()).toBe(true);
  expect(draftShown()).toBe(true);
  expect(savedValue('options:' + id)).toBeDefined();
  if (kind === 'text') expect(readDraft(id)?.text).toBe('unfinished');
  if (kind === 'attachment') expect(readDraft(id)?.images).toHaveLength(1);
});

it('leaves the focus in the message when the number of its new session is pressed', async () => {
  await open('draft:number');
  await act(async () => { window.dispatchEvent(Object.assign(new Event('keydown'), { key: '1', code: 'Digit1', ctrlKey: true, metaKey: false })); });
  await act(async () => { window.dispatchEvent(Object.assign(new Event('keydown'), { key: '1', code: 'Digit1', ctrlKey: false, metaKey: true })); });
  expect(focusSection).not.toHaveBeenCalled();
});

it('moves the focus to the pane that is left when one is closed from the keyboard', async () => {
  await openWith('text');
  await click();
  const draft = view.root.findAll(n => typeof n.props.draftId === 'string' && typeof n.props.onFocus === 'function')[0];
  await act(async () => draft.props.onFocus(draft.props.index));
  expect(sessionShown() && draftShown()).toBe(true);
  focusSection.mockClear();
  // Only one of the two is the shortcut of this system.
  for (const [ctrlKey, metaKey] of [[true, false], [false, true]]) {
    if (draftShown()) await act(async () => { window.dispatchEvent(Object.assign(new Event('keydown'), { key: 'w', code: 'KeyW', ctrlKey, metaKey })); });
  }
  expect(draftShown()).toBe(false);
  expect(sessionShown()).toBe(true);
  expect(focusSection).toHaveBeenCalledOnce();
});

it.each(['itself', 'an earlier part of it'])('opens a session at the message a search found in %s', async where => {
  const from = { provider: 'codex' as const, id: 'before-the-switch' };
  const to = { provider: done.provider, id: done.id };
  vi.mocked(api.conversationLinks).mockResolvedValue([{ from, to, title: '', marker: 'm', pending: false, started_at: 0 }]);
  await open('draft:search');
  await act(async () => view.root.findAll(n => typeof n.props.onView === 'function')[0].props.onView('search'));
  await act(async () => { await vi.dynamicImportSettled(); });
  const hit = where === 'itself' ? to : from;
  await act(async () => openHit(hit, '42:0'));
  const pane = () => view.root.findByProps({ 'data-id': done.id });
  expect(JSON.parse(pane().props['data-jump'])).toEqual({ session: sessionKey(hit), message: '42:0' });
  // Once there, a pane that is drawn anew does not go back to it.
  await act(async () => pane().props.onBlur());
  expect(pane().props['data-jump']).toBeUndefined();
});

it('gives up on the message a search found once another pane is used', async () => {
  // It holds work, so the session opens beside it.
  await openWith('text');
  await act(async () => view.root.findAll(n => typeof n.props.onView === 'function')[0].props.onView('search'));
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => openHit({ provider: done.provider, id: done.id }, '42:0'));
  const pane = () => view.root.findByProps({ 'data-id': done.id });
  expect(pane().props['data-jump']).toBeDefined();
  const go = (index: number) => act(async () => view.root.findAll(n => typeof n.props.onFocus === 'function' && n.props.index === index)[0].props.onFocus(index));
  const [here, other] = pane().props['data-pane'] === 0 ? [0, 1] : [1, 0];
  await go(other);
  await go(here);
  expect(pane().props['data-jump']).toBeUndefined();
});
