import { memo } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api, ApiError } from '../api';
import * as app from '../state/app';
import { SEND_KEYS } from '../lib/sendKey';
import { allSessions } from '../lib/status';
import { createLiveStore } from '../lib/useLive';
import { buildBoard } from '../mock/fixtures';
import { prepareRecovery, savedValue, savedValueKey, saveValue } from '../lib/recoveryStorage';
import { changeQueued, enqueue, queueEntries, savedQueueMode, saveQueueMode, sendQueuedNow } from '../lib/sessionQueue';
import { Pane } from './Pane';
import { Transcript } from './Transcript';
import { NewSessionPane } from './NewSessionDialog';
import { DEFAULT_SETTINGS } from '../state/defaults';
import { SessionComposer, type Outbox } from './SessionComposer';
import { ComposerFooter } from './ComposerFooter';
import { createPendingOutbox } from '../lib/live';
import * as menu from './Menu';
import { translate } from '../i18n';
import * as phone from '../lib/phone';
import { PhoneWorkspace } from '../screens/PhoneWorkspace';
import { readDraft, saveDraft } from '../lib/composerDraft';
import { parseHash, parseOpenKey } from '../lib/route';
import { clearNewSessionDraft, phoneDraftPane } from '../lib/draftPane';
import { DraftAttachments } from './MessageImages';
import { ProviderField } from './SessionFields';

vi.mock('./Transcript', () => ({ Transcript: () => null }));
vi.mock('./PaneHeader', () => ({ PaneHeader: () => null }));

const session = { ...allSessions(buildBoard()).find(s => s.provider === 'claude')!, status: 'idle' as const, root_status: undefined, needs: null, managed: true, writer: undefined } as unknown as Parameters<typeof SessionComposer>[0]['session'];
const key = 'claude:' + session.id;
const listeners = new Set<(e: { key: string | null }) => void>();
let view: ReactTestRenderer;
let box: { value: string };
const onSwitch = vi.fn();
const message = (text: string) => ({ kind: 'message' as const, text, payload: { provider: 'claude' as const, session_id: session.id, cwd: '/w', prompt: text } });
const makeOutbox = () => ({ add: vi.fn(() => 1), sent: vi.fn(), failed: vi.fn(), discard: vi.fn() });
function phoneOutbox() {
  const rows = createPendingOutbox(true);
  return {
    ...rows,
    interrupt: () => rows.interrupt(key),
    add: (text: string, record: string, receipt?: string, fork?: boolean) => rows.add(key, text, record, [], receipt, fork),
    receipt: (id: number) => {
      const row = rows.get().find(p => p.id === id)!;
      return { id: row.receipt!, at: row.at };
    },
  };
}
const mount = (outbox: Outbox = makeOutbox(), source = session) => act(async () => {
  view = create(<SessionComposer session={source} activeRun={false} title="Fixture"
    outbox={outbox} onSwitch={onSwitch}
    getHistory={() => []} feed={createLiveStore()} refreshBoard={vi.fn()} />, {
    createNodeMock: element => element.type === 'textarea' ? box : { focus: () => {}, style: {}, querySelector: () => null, scrollIntoView: () => {} },
  });
});
const wait = () => act(async () => { await vi.advanceTimersByTimeAsync(2100); });
const tell = (name: string) => act(async () => { for (const f of listeners) f({ key: savedValueKey(name)! }); });
const badge = () => view.root.findAll(n => n.type === 'button' && String(n.props.className).includes('fork-badge')).map(n => n.children.join(''));

beforeEach(async () => {
  vi.useFakeTimers();
  const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
  box = Object.assign({ value: '' }, { focus: () => {}, style: {}, scrollHeight: 20, setSelectionRange: () => {} });
  const target = {
    addEventListener: (type: string, f: never) => { if (type === 'storage') listeners.add(f); }, removeEventListener: (_: string, f: never) => { listeners.delete(f); },
  };
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('localStorage', {
    get length() { return rows.size; }, key: (i: number) => [...rows.keys()][i] ?? null,
    getItem: (k: string) => rows.get(k) ?? null, setItem: (k: string, v: string) => { rows.set(k, v); }, removeItem: (k: string) => { rows.delete(k); },
  });
  vi.stubGlobal('window', { ...target, setTimeout, clearTimeout, setInterval, clearInterval, innerWidth: 1000, innerHeight: 800, matchMedia: () => ({ matches: false, ...target }) });
  vi.stubGlobal('document', { ...target, hasFocus: () => false, hidden: false, body: {}, activeElement: null });
  vi.stubGlobal('getComputedStyle', () => ({ maxHeight: '200px', lineHeight: '20px' }));
  vi.stubGlobal('navigator', {});
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
  vi.stubGlobal('fetch', vi.fn(async (url: string) => String(url).endsWith('/chat-recovery/key') ? Response.json({ key: btoa('X'.repeat(32)) }) : Response.json({ error: 'not_found' }, { status: 404 })));
  await prepareRecovery();
  vi.spyOn(api, 'liveSnapshot').mockRejectedValue(new ApiError(404, 'not_found'));
  vi.spyOn(api, 'sendPrompt').mockImplementation(async p => ({ ok: true, auto_sent: true, session_id: p.session_id, mode: 'headless' }) as never);
  vi.spyOn(api, 'newSession').mockResolvedValue({ ok: true, provider: 'claude', session_id: 'fresh' } as never);
  vi.spyOn(api, 'getPermissionModes').mockResolvedValue({ claude: [{ id: 'mode', label: 'Mode', default: 'ask', options: [{ id: 'ask', label: 'Ask' }, { id: 'plan', label: 'Plan' }] }], codex: [], antigravity: [] } as never);
});
afterEach(async () => { await act(async () => view.unmount()); onSwitch.mockClear(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it.each(['modEnter', 'shiftEnter'] as const)('uses %s from the folder field and respects IME input', async sendKey => {
  const modifier = sendKey === 'shiftEnter' ? 'shiftKey' : SEND_KEYS.modEnter[0] === '⌘' ? 'metaKey' : 'ctrlKey';
  vi.spyOn(app, 'useDashboard').mockReturnValue({ loading: false } as ReturnType<typeof app.useDashboard>);
  const settings = app.useSettings;
  vi.spyOn(app, 'useSettings').mockImplementation(() => {
    const ctx = settings();
    return { ...ctx, settings: { ...ctx.settings, sendKey } };
  });
  vi.stubGlobal('HTMLElement', class { closest() { return null; } });
  vi.stubGlobal('HTMLSelectElement', class {});
  await act(async () => {
    view = create(<NewSessionPane draftId="first" folders={['/w']} focused={false}
      initialProvider="codex" onClose={vi.fn()} onOpen={onSwitch} />);
  });
  const press = (flags = {}) => act(async () => {
    const nativeEvent = { key: 'Enter', ...flags };
    view.root.findByType('section').props.onKeyDown({ ...nativeEvent, nativeEvent, preventDefault: vi.fn(),
      target: new HTMLElement(), currentTarget: { contains: () => true } });
  });
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: '안녕' } }));
  await press({ [modifier]: true, isComposing: true });
  await press({ [modifier]: true, keyCode: 229 });
  await press();
  expect(api.newSession).not.toHaveBeenCalled();
  await press({ [modifier]: true });
  expect(api.newSession).toHaveBeenCalledOnce();
});

it('reopens the phone draft after leaving the form and drops it on discard', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  vi.stubGlobal('location', new URL('https://phone.test'));
  const host = (desktop: string) => ({ desktop, key: btoa(desktop.repeat(32)), device: 'phone', name: 'phone', via: 'lan' });
  const pairing = vi.spyOn(phone, 'loadCreds').mockReturnValue(host('A'));
  vi.spyOn(app, 'usePhoneApprovals').mockReturnValue({ approvals: [], verified: true });
  const settings = app.useSettings;
  vi.spyOn(app, 'useSettings').mockImplementation(() => ({ ...settings(), loaded: true }));
  vi.spyOn(app, 'useDashboard').mockReturnValue({ loading: false } as ReturnType<typeof app.useDashboard>);
  vi.spyOn(app, 'useBoard').mockReturnValue({ data: buildBoard(), loading: false } as ReturnType<typeof app.useBoard>);
  vi.spyOn(app, 'useData').mockImplementation(() => ({ board: app.useBoard(), dashboard: app.useDashboard() }));
  Object.assign(window, { dispatchEvent: vi.fn() });
  Object.assign(document, { querySelector: () => null });
  vi.stubGlobal('history', { state: { phoneList: true }, back: vi.fn(), pushState: (_: unknown, __: string, hash: string) => { location.hash = hash; } });
  const open = async () => {
    location.hash = '#/';
    await act(async () => { view = create(<PhoneWorkspace openParam={null} />); });
    const button = view.root.findAllByType('button').find(b => b.children.join('') === 'New session')!;
    expect(button.props.disabled).toBeFalsy();
    await act(async () => button.props.onClick());
    const key = parseHash(location.hash).open;
    await act(async () => { view.update(<PhoneWorkspace openParam={key} />); });
    return parseOpenKey(key)!.id;
  };
  const id = await open();
  saveDraft('claude:existing', 'keep', []);
  await act(async () => view.root.findByType(ProviderField).props.onChange('codex'));
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: 'unfinished' } }));
  await act(async () => view.unmount());
  pairing.mockReturnValue(host('B'));
  expect(phoneDraftPane('claude').id).not.toBe(id);
  pairing.mockReturnValue(host('A'));
  expect(await open()).toBe(id);
  expect(view.root.findByType(ProviderField).props.value).toBe('codex');
  expect(view.root.findByType('textarea').props.value).toBe('unfinished');
  await act(async () => view.root.findByType(NewSessionPane).props.onClose());
  expect(readDraft(id)).toBeUndefined();
  expect(savedValue('options:' + id)).toBeUndefined();
  await act(async () => view.unmount());
  const empty = await open();
  expect(empty).not.toBe(id);
  expect(savedValue('options:' + empty)).toBeUndefined();
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: '  ' } }));
  expect(readDraft(empty)).toBeUndefined();
  expect(readDraft('claude:existing')?.text).toBe('keep');
});

function openPhoneDraft(id: string, onOpen = onSwitch) {
  return openDraft(id, true, onOpen);
}

function openDraft(id: string, mobile = false, onOpen = onSwitch) {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(mobile);
  vi.spyOn(app, 'useDashboard').mockReturnValue({ loading: false } as ReturnType<typeof app.useDashboard>);
  return act(async () => {
    view = create(<NewSessionPane draftId={id} folders={['/w']} focused initialProvider={mobile ? 'claude' : 'codex'} onClose={vi.fn()} onOpen={onOpen} />);
  });
}

it.each(['sent', 'edited', 'attachment'])('rechecks a new-session draft another tab changed (%s)', async change => {
  const id = 'draft:stale-' + change;
  saveDraft(id, 'first', []);
  await openDraft(id);
  const image = { id: 1, path: '/new.png', preview: '' };
  const stored = change === 'sent' ? undefined : { text: change === 'edited' ? 'second' : 'first', images: change === 'attachment' ? [image] : [] };
  saveValue('draft:' + id, stored);
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(api.newSession).not.toHaveBeenCalled();
  expect(view.root.findByType('textarea').props.value).toBe(stored?.text ?? '');
  if (change === 'attachment') expect(view.root.findByType(DraftAttachments).props.images).toEqual([image]);
  expect(readDraft(id)).toEqual(stored);
});

it.each(['first', 'waiting'])('holds the draft lock from comparison through cleanup (%s tab)', async tab => {
  const id = 'draft:lock-' + tab;
  saveDraft(id, 'first', []);
  await openDraft(id);
  const released = vi.fn();
  const request = vi.fn(async (_name: string, run: () => Promise<void>) => {
    // The other tab finishes just before this tab gets the lock.
    if (tab === 'waiting') saveValue('draft:' + id);
    await run();
    released(readDraft(id));
  });
  vi.stubGlobal('navigator', { locks: { request } });
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(api.newSession).toHaveBeenCalledTimes(tab === 'waiting' ? 0 : 1);
  expect(request).toHaveBeenCalledWith('seeagents/start/' + id, expect.any(Function));
  expect(released).toHaveBeenCalledExactlyOnceWith(undefined);
  if (tab === 'waiting') expect(view.root.findByType('textarea').props.value).toBe('');
});

it.each(['before', 'during', 'empty'])('checks the draft around worktree creation (%s)', async change => {
  const id = 'draft:worktree-' + change;
  if (change !== 'empty') saveDraft(id, 'first', []);
  saveValue('options:' + id, { useWorktree: true, branch: 'topic' });
  const setup = { sources: [], copy: [], run: [], trusted: false, error: null };
  vi.spyOn(api, 'getWorktrees').mockResolvedValue({ root: '/w', base: null, branches: [], worktrees: [], setup });
  const create = vi.spyOn(api, 'createWorktree').mockImplementation(async () => {
    if (change === 'during') saveDraft(id, 'second', []);
    return { path: '/topic', branch: 'topic', copied: [], skipped: [], setup };
  });
  await openDraft(id);
  if (change === 'before') saveValue('draft:' + id);
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(create).toHaveBeenCalledTimes(change === 'before' ? 0 : 1);
  expect(api.newSession).not.toHaveBeenCalled();
  expect(view.root.findByType('textarea').props.value).toBe(change === 'during' ? 'second' : '');
});

const page = () => JSON.stringify(view.toJSON());
const pressStart = () => act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());

it('says in words why no worktree can be made', async () => {
  vi.spyOn(api, 'getWorktrees').mockRejectedValue(new ApiError(404, 'not_a_repo'));
  saveValue('options:draft:norepo', { useWorktree: true, branch: 'topic' });
  await openDraft('draft:norepo');
  expect(page()).toContain(translate('en', 'library.err.notRepo'));
  expect(page()).not.toContain('not_a_repo');
  await act(async () => view.unmount());

  const setup = { sources: [], copy: [], run: [], trusted: false, error: null };
  vi.mocked(api.getWorktrees).mockResolvedValue({ root: '/w', base: null, branches: [], worktrees: [], setup });
  const create = vi.spyOn(api, 'createWorktree').mockRejectedValue(new ApiError(409, 'branch_exists'));
  // A typed name is the user's: only a made-up one may get a number.
  for (const [branch, asked] of [['topic', ['topic', false]], ['', ['seeagents/readme', true]]] as const) {
    const id = 'draft:taken-' + branch;
    saveDraft(id, 'README 고쳐 줘', []);
    saveValue('options:' + id, { useWorktree: true, branch });
    await openDraft(id);
    await pressStart();
    expect(create).toHaveBeenLastCalledWith('/w', asked[0], 'HEAD', asked[1]);
    expect(page()).toContain(translate('en', 'library.err.branchExists'));
    expect(page()).not.toContain('branch_exists');
    if (!branch) break;
    await act(async () => view.unmount());
  }
  vi.mocked(api.newSession).mockRejectedValue(new ApiError(400, 'cli_missing; cli: codex'));
  await act(async () => view.root.findAllByProps({ type: 'checkbox' }).at(-1)!.props.onChange({ target: { checked: false } }));
  await pressStart();
  expect(page()).toContain('codex executable');
  expect(page()).not.toContain('cli_missing');
});

it.each([['packages/web', null], [null, 'packages/new']])('starts in the chosen folder of a new worktree (%s), or says it is not there (%s)', async (inside, missing) => {
  const id = 'draft:folder-' + inside;
  saveDraft(id, 'first', []);
  saveValue('options:' + id, { useWorktree: true, branch: 'topic' });
  const setup = { sources: [], copy: [], run: [], trusted: false, error: null };
  vi.spyOn(api, 'getWorktrees').mockResolvedValue({ root: '/w', base: null, branches: [], worktrees: [], setup });
  const cwd = inside ? '/topic/' + inside : '/topic';
  vi.spyOn(api, 'createWorktree').mockResolvedValue({ path: '/topic', cwd, folder_missing: missing, branch: 'topic', copied: [], skipped: [], setup });
  await openDraft(id);
  await pressStart();
  if (missing) {
    // Told before anything runs there.
    expect(api.newSession).not.toHaveBeenCalled();
    expect(page()).toContain(translate('en', 'worktrees.folderMissing', { folder: missing }));
    await pressStart();
  }
  expect(api.newSession).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ cwd }));
});

const files = (n: number, type = 'text/plain') => Array.from({ length: n }, (_, i) => new File(['x'], `note-${i}.txt`, { type }));
const paste = (list: File[]) => act(async () => view.root.findByType('section').props.onPaste({ clipboardData: { files: list }, preventDefault: vi.fn() }));
const drop = async (list: File[]) => {
  const e = { dataTransfer: { types: ['Files'], files: list, items: list.map(file => ({ kind: 'file', getAsFile: () => file })) }, currentTarget: { contains: () => true }, target: {}, preventDefault: vi.fn() };
  await act(async () => view.root.findByType('section').props.onDrop(e));
  return e.preventDefault;
};
const pickFiles = (list: File[]) => act(async () => view.root.findByProps({ type: 'file' }).props.onChange({ target: { files: list, value: '' } }));

it('sends pasted, dropped and picked files with the first message', async () => {
  const id = 'draft:files';
  const attach = vi.spyOn(api, 'attachFile').mockImplementation(async file => ({ path: `/a/attachments/${file.name}` }));
  await openDraft(id);
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: 'look' } }));
  await paste(files(1));
  // The page itself does not open what is dropped.
  expect(await drop(files(1))).toHaveBeenCalled();
  await pickFiles(files(6));
  expect(attach).toHaveBeenCalledTimes(6);
  expect(page()).toContain(translate('en', 'composer.imagesSkipped', { n: 2 }));
  expect(readDraft(id)).toMatchObject({ text: 'look', images: Array(6).fill({}) });
  await pressStart();
  const sent = vi.mocked(api.newSession).mock.lastCall![0].prompt!;
  expect(sent.startsWith('look\n\n')).toBe(true);
  expect(sent.match(/\[Attached image: \/a\/attachments\/note-/g)).toHaveLength(6);
  expect(readDraft(id)).toBeUndefined();
});

it('waits for a file on its way, and tells one that failed', async () => {
  const id = 'draft:slow-file';
  let finish!: (path: string) => void, refuse!: (e: unknown) => void;
  vi.spyOn(api, 'attachFile').mockImplementation(() => new Promise((yes, no) => { finish = path => yes({ path }); refuse = no; }));
  await openDraft(id);
  await paste(files(1));
  await pressStart();
  expect(api.newSession).not.toHaveBeenCalled();
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: 'typed meanwhile' } }));
  await act(async () => finish('/a/attachments/one'));
  expect(readDraft(id)).toMatchObject({ text: 'typed meanwhile', images: [{ path: '/a/attachments/one' }] });
  await paste(files(1));
  await act(async () => refuse(new ApiError(500, 'HTTP 500')));
  expect(view.root.findByType(DraftAttachments).props.images).toHaveLength(1);
  expect(page()).toContain('Could not attach file');
  // Arriving after the form was closed, it does not bring the draft back.
  await paste(files(1));
  await act(async () => view.unmount());
  clearNewSessionDraft(id);
  await act(async () => finish('/a/attachments/late'));
  expect(readDraft(id)).toBeUndefined();
  await openDraft(id);
});

it('says that a terminal takes no files instead of dropping them', async () => {
  const attach = vi.spyOn(api, 'attachFile');
  await openDraft('draft:terminal-files');
  await act(async () => view.root.findAllByProps({ type: 'checkbox' })[0].props.onChange({ target: { checked: true } }));
  expect(await drop(files(1))).toHaveBeenCalled();
  expect(attach).not.toHaveBeenCalled();
  expect(page()).toContain('A terminal cannot take attached files');
});

it('can start a desktop draft when storage is full', async () => {
  await openDraft('draft:full');
  vi.spyOn(localStorage, 'setItem').mockImplementation(() => { throw new Error('full'); });
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: 'only here' } }));
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(api.newSession).toHaveBeenCalledWith(expect.objectContaining({ prompt: 'only here' }));
  expect(onSwitch).toHaveBeenCalledOnce();
});

it('treats an attachment alone as a desktop message when choosing Terminal', async () => {
  const id = 'draft:attachment';
  saveDraft(id, '', [{ id: 1, path: '/saved.png', preview: '' }]);
  await openDraft(id);
  expect(view.root.findAllByProps({ type: 'checkbox' })[0].props.disabled).toBe(true);
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(api.newSession).toHaveBeenCalledWith(expect.objectContaining({ prompt: '[Attached image: /saved.png]' }));
  expect(onSwitch).toHaveBeenCalledOnce();
});

it('shows a message recovered while opening a desktop terminal', async () => {
  const id = 'draft:late-terminal';
  vi.spyOn(api, 'folderTerminalTicket').mockImplementation(async () => {
    saveDraft(id, 'recovered', []);
    return {} as never;
  });
  await openDraft(id);
  await act(async () => view.root.findAllByProps({ type: 'checkbox' })[0].props.onChange({ target: { checked: true } }));
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(onSwitch).not.toHaveBeenCalled();
  expect(view.root.findByType('textarea').props.value).toBe('recovered');
});

it('opens a terminal with only whitespace in the new-session prompt', async () => {
  vi.spyOn(api, 'folderTerminalTicket').mockResolvedValue({} as never);
  await openDraft('draft:terminal');
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: '  ' } }));
  await act(async () => view.root.findAllByProps({ type: 'checkbox' })[0].props.onChange({ target: { checked: true } }));
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(api.folderTerminalTicket).toHaveBeenCalledOnce();
  expect(onSwitch).toHaveBeenCalledWith(expect.objectContaining({ provider: 'terminal', cwd: '/w' }));
  expect(readDraft('draft:terminal')).toBeUndefined();
});

it.each(['sent', 'edited', 'failed'])('delivers a pending phone start to the reopened draft (%s)', async result => {
  const id = 'draft:' + result;
  const image = { id: 1, path: '/sent.png', preview: '' };
  const extra = { id: 2, path: '/new.png', preview: '' };
  saveDraft(id, 'first', [image]);
  let finish!: () => void;
  vi.mocked(api.newSession).mockReturnValueOnce(new Promise((resolve, reject) => {
    finish = () => result === 'failed' ? reject(new Error('offline')) : resolve({ ok: true, session_id: 'fresh' } as never);
  }));
  const start = () => view.root.findByProps({ 'data-start': true }).props;
  await openPhoneDraft(id);
  await act(async () => { start().onClick(); });
  await act(async () => view.unmount());
  const reopened = vi.fn();
  await openPhoneDraft(id, reopened);
  expect(start().disabled).toBe(true);
  expect(JSON.stringify(view.toJSON())).toContain('Sending…');
  await act(async () => { start().onClick(); });
  expect(api.newSession).toHaveBeenCalledOnce();
  if (result === 'edited') saveDraft(id, 'second', [image, extra]);
  await act(async () => finish());
  expect(onSwitch).not.toHaveBeenCalled();
  if (result === 'sent') {
    expect(reopened).toHaveBeenCalledExactlyOnceWith({ provider: 'claude', id: 'fresh' });
    expect(readDraft(id)).toBeUndefined();
  } else {
    expect(reopened).not.toHaveBeenCalled();
    expect(start().disabled).toBe(false);
    const text = result === 'edited' ? 'second' : 'first';
    expect(view.root.findByType('textarea').props.value).toBe(text);
    expect(readDraft(id)).toEqual({ text, images: [result === 'edited' ? extra : image] });
    expect(phoneDraftPane('claude').id).toBe(id);
    if (result === 'failed') expect(JSON.stringify(view.toJSON())).toContain('offline');
  }
});

it.each(['sent', 'failed'])('gives a start that ended with no form open to the next one (%s)', async result => {
  const id = 'draft:away-' + result;
  saveDraft(id, 'first', []);
  let finish!: () => void;
  vi.mocked(api.newSession).mockReturnValueOnce(new Promise((resolve, reject) => {
    finish = () => result === 'failed' ? reject(new Error('offline')) : resolve({ ok: true, session_id: 'fresh' } as never);
  }));
  await openPhoneDraft(id);
  await act(async () => { view.root.findByProps({ 'data-start': true }).props.onClick(); });
  await act(async () => view.unmount());
  await act(async () => finish());
  const reopened = vi.fn();
  await openPhoneDraft(id, reopened);
  if (result === 'sent') expect(reopened).toHaveBeenCalledExactlyOnceWith({ provider: 'claude', id: 'fresh' });
  else {
    expect(reopened).not.toHaveBeenCalled();
    expect(view.root.findByType('textarea').props.value).toBe('first');
    expect(JSON.stringify(view.toJSON())).toContain('offline');
  }
});

it.each(['/gone', ''])('requires a fresh phone folder choice for saved folder %j', async cwd => {
  const id = 'draft:missing-folder';
  saveDraft(id, 'first', []);
  saveValue('options:' + id, { cwd, configuring: false });
  await openPhoneDraft(id);
  const start = () => view.root.findByProps({ 'data-start': true }).props;
  expect(start().disabled).toBe(true);
  const select = view.root.findByType('select');
  const unavailable = select.findByProps({ value: cwd, disabled: true });
  expect(unavailable.children.join('')).toContain(cwd ? 'unavailable' : 'Choose a folder');
  await act(async () => select.props.onChange({ target: { value: '/w' } }));
  expect(start().disabled).toBe(false);
  await act(async () => start().onClick());
  expect(api.newSession).toHaveBeenCalledWith(expect.objectContaining({ cwd: '/w' }));
});

it('keeps phone attachments when editing a restored new session and includes them on send', async () => {
  const id = 'draft:with-image';
  const image = { id: 1, path: '/attachments/photo.png', preview: '' };
  saveDraft(id, '', [image]);
  await openPhoneDraft(id);
  await act(async () => view.root.findByType('textarea').props.onChange({ target: { value: 'look' } }));
  expect(readDraft(id)?.images).toEqual([image]);
  expect(phoneDraftPane('claude').id).toBe(id);
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(api.newSession).toHaveBeenCalledWith(expect.objectContaining({ prompt: 'look\n\n[Attached image: /attachments/photo.png]' }));
  expect(readDraft(id)).toBeUndefined();
  expect(phoneDraftPane('claude').id).not.toBe(id);
});

/** A window with its settings loaded. `renders` counts how often its context changed. */
async function openWindow(onPhone = false) {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(onPhone);
  location.hash = '#/temporary';
  Object.assign(document, { documentElement: { dataset: {}, classList: { toggle: vi.fn() } } });
  const win = { ctx: undefined as unknown as ReturnType<typeof app.useSettings>, renders: 0 };
  const Probe = memo(() => { win.ctx = app.useSettings(); win.renders++; return null; });
  await act(async () => { view = create(<app.AppProviders><Probe /></app.AppProviders>); });
  return win;
}
const poll = () => act(async () => { await vi.advanceTimersByTimeAsync(15000); });

it.each([false, true])('applies every setting another window saved, and renders only for a change (phone: %s)', async onPhone => {
  const read = vi.spyOn(api, 'getSettings').mockImplementation(async () => structuredClone(DEFAULT_SETTINGS));
  const win = await openWindow(onPhone);
  await poll();
  const before = win.renders;
  await poll();
  expect(win.renders).toBe(before);
  const saved = {
    ...DEFAULT_SETTINGS, language: 'ko' as const, clock: '12h' as const,
    privacy: { ...DEFAULT_SETTINGS.privacy, mask: true },
    sessionMeta: { 'claude:a': { title: 'Renamed', pinned: true } }, pinnedFolders: { 'project:/a': 1 },
    prices: [{ model: 'gpt-6', input: 1, output: 2 }],
  };
  const layout = { ...DEFAULT_SETTINGS.layout, panes: [{ provider: 'claude', id: 'elsewhere' }] };
  read.mockImplementation(async () => structuredClone({ ...saved, layout }) as never);
  await poll();
  // The panes open there stay there.
  expect(win.ctx.settings).toEqual(saved);
  expect(win.ctx.pricesApplied).toEqual(saved.prices);
  // What was removed there is gone here too.
  read.mockImplementation(async () => structuredClone({ ...saved, sessionMeta: {} }) as never);
  await poll();
  expect(win.ctx.settings.sessionMeta).toEqual({});
});

it('keeps unsaved and in-flight changes over an older answer, and drops one read before a save', async () => {
  const read = vi.spyOn(api, 'getSettings').mockResolvedValue(DEFAULT_SETTINGS);
  const win = await openWindow();
  let finish!: (saved: typeof DEFAULT_SETTINGS) => void;
  vi.spyOn(api, 'patchSettings').mockImplementation(() => new Promise(resolve => { finish = resolve as never; }));
  const other = { ...DEFAULT_SETTINGS, language: 'ja' as const };
  read.mockResolvedValue(other);
  await act(async () => win.ctx.patch({ clock: '12h', sessionMeta: { 'claude:a': { title: 'Mine' } } }));
  await act(async () => { await vi.advanceTimersByTimeAsync(400); });
  await act(async () => win.ctx.patch({ privacy: { mask: true } }));
  const mine = { clock: '12h', language: 'ja', privacy: { mask: true }, sessionMeta: { 'claude:a': { title: 'Mine' } } };
  // Both are still on their way: one sent, one waiting for it.
  await poll();
  expect(win.ctx.settings).toMatchObject(mine);
  // An answer read before the save, which arrives after it.
  let late!: (saved: typeof DEFAULT_SETTINGS) => void;
  read.mockImplementation(() => new Promise(resolve => { late = resolve; }));
  await poll();
  await act(async () => finish({ ...other, clock: '12h', sessionMeta: { 'claude:a': { title: 'Mine' } } }));
  await act(async () => late(other));
  expect(win.ctx.settings).toMatchObject(mine);
});

it('does not let a sharing answer from before a save undo that save', async () => {
  const read = vi.spyOn(api, 'getSettings').mockResolvedValue(DEFAULT_SETTINGS);
  const win = await openWindow();
  const saved = { ...DEFAULT_SETTINGS, clock: '12h' as const, phoneSessions: ['claude:a'] };
  let share!: () => void;
  vi.spyOn(api, 'patchSettings').mockImplementation(async patch => {
    if (!('phoneSessions' in patch)) return saved;
    await new Promise<void>(resolve => { share = resolve; });
    return { ...DEFAULT_SETTINGS, phoneSessions: ['claude:a'] };
  });
  let sharing!: Promise<boolean>;
  await act(async () => { sharing = win.ctx.setPhoneShared('claude:a', true); });
  await act(async () => win.ctx.patch({ clock: '12h' }));
  await act(async () => { await vi.advanceTimersByTimeAsync(400); });
  read.mockResolvedValue(saved);
  await act(async () => { share(); await sharing; });
  expect(win.ctx.settings).toMatchObject({ clock: '12h', phoneSessions: ['claude:a'] });
});

it('follows the desktop on the phone settings poll except for what the phone chose itself', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  location.hash = '#/temporary';
  Object.assign(document, { documentElement: { dataset: {}, classList: { toggle: vi.fn() } } });
  const read = vi.spyOn(api, 'getSettings').mockResolvedValue(DEFAULT_SETTINGS);
  const write = vi.spyOn(api, 'patchSettings');
  let ctx!: ReturnType<typeof app.useSettings>;
  function Probe() { ctx = app.useSettings(); return null; }
  await act(async () => { view = create(<app.AppProviders><Probe /></app.AppProviders>); });
  await act(async () => ctx.patch({ theme: 'dark', sendKey: 'modEnter' }));
  for (const localSessionsOnly of [true, false]) {
    read.mockResolvedValue({ privacy: { localSessionsOnly }, theme: 'light', sendKey: 'enter' });
    await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
    expect(ctx.settings.privacy.localSessionsOnly).toBe(localSessionsOnly);
    await act(async () => ctx.patch({ privacy: { localSessionsOnly: !localSessionsOnly, mask: true } }));
    expect(ctx.settings.privacy.localSessionsOnly).toBe(localSessionsOnly);
    expect(ctx.settings.privacy.mask).toBe(true);
    expect(ctx.settings.theme).toBe('dark');
    expect(ctx.settings.sendKey).toBe('modEnter');
  }
  expect(write).not.toHaveBeenCalled();
});

it('polls phone sharing and never writes a stale list back with another edit', async () => {
  location.hash = '#/temporary';
  Object.assign(document, { documentElement: { dataset: {}, classList: { toggle: vi.fn() } } });
  const stale = { ...DEFAULT_SETTINGS, phoneSessions: ['claude:a'] };
  const saved = { ...DEFAULT_SETTINGS, phoneSessions: ['codex:b'], privacy: { ...DEFAULT_SETTINGS.privacy, localSessionsOnly: true } };
  const read = vi.spyOn(api, 'getSettings').mockResolvedValue(stale);
  const write = vi.spyOn(api, 'patchSettings').mockResolvedValue(saved);
  let ctx!: ReturnType<typeof app.useSettings>;
  function Probe() { ctx = app.useSettings(); return null; }
  await act(async () => { view = create(<app.AppProviders><Probe /></app.AppProviders>); });
  read.mockResolvedValue(saved);
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(ctx.settings.phoneSessions).toEqual(saved.phoneSessions);
  expect(ctx.settings.privacy.localSessionsOnly).toBe(true);
  await act(async () => ctx.patch({ theme: 'dark', phoneSessions: stale.phoneSessions }));
  expect(write).toHaveBeenCalledWith({ theme: 'dark' }, false);
  write.mockRejectedValueOnce(new Error('offline'));
  await act(async () => { await expect(ctx.setPhoneShared('codex:b', false)).rejects.toThrow('offline'); });
  expect(write).toHaveBeenLastCalledWith({ phoneSessions: { 'codex:b': false } });
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(write).toHaveBeenCalledTimes(2);
  expect(ctx.settings.phoneSessions).toEqual(saved.phoneSessions);
  write.mockResolvedValueOnce(DEFAULT_SETTINGS);
  await act(async () => { await ctx.setPhoneShared('codex:b', false); });
  expect(ctx.settings.phoneSessions).toEqual([]);
});

it('follows saved send keys by poll and storage notice without replacing a local edit', async () => {
  location.hash = '#/temporary';
  Object.assign(document, { documentElement: { dataset: {}, classList: { toggle: vi.fn() } } });
  const read = vi.spyOn(api, 'getSettings').mockResolvedValue(DEFAULT_SETTINGS);
  let ctx!: ReturnType<typeof app.useSettings>;
  function Probe() { ctx = app.useSettings(); return null; }
  await act(async () => { view = create(<app.AppProviders><Probe /></app.AppProviders>); });
  read.mockResolvedValue({ ...DEFAULT_SETTINGS, sendKey: 'shiftEnter' });
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(ctx.settings.sendKey).toBe('shiftEnter');
  const notice = () => act(async () => { for (const f of listeners) f({ key: 'seeagents.settings.sendKey' }); });
  read.mockResolvedValue(DEFAULT_SETTINGS);
  await notice();
  expect(ctx.settings.sendKey).toBe('enter');
  let finish!: (saved: typeof DEFAULT_SETTINGS) => void;
  vi.spyOn(api, 'patchSettings').mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  await act(async () => ctx.patch({ sendKey: 'modEnter' }));
  read.mockResolvedValue({ ...DEFAULT_SETTINGS, sendKey: 'shiftEnter' });
  await notice();
  expect(ctx.settings.sendKey).toBe('modEnter');
  await act(async () => { await vi.advanceTimersByTimeAsync(400); });
  read.mockResolvedValue(DEFAULT_SETTINGS);
  await notice();
  expect(ctx.settings.sendKey).toBe('modEnter');
  await act(async () => finish({ ...DEFAULT_SETTINGS, sendKey: 'modEnter' }));
  expect(localStorage.getItem('seeagents.settings.sendKey')).toMatch(/^modEnter@/);
});

it('replaces the selection with Alt+Enter and saves the draft when insertText is unavailable', async () => {
  await mount();
  const field = () => view.root.findByType('textarea').props;
  const setRangeText = vi.fn((value: string, start: number, end: number) => {
    box.value = box.value.slice(0, start) + value + box.value.slice(end);
  });
  Object.assign(box, {
    value: 'one two', selectionStart: 3, selectionEnd: 4, setRangeText,
    dispatchEvent: (e: Event) => { if (e.type === 'input' && e.bubbles) field().onChange({ target: box }); },
  });
  await act(async () => field().onChange({ target: box }));
  const nativeEvent = { key: 'Enter', altKey: true };
  const preventDefault = vi.fn();
  await act(async () => field().onKeyDown({ ...nativeEvent, nativeEvent, preventDefault, currentTarget: box }));
  expect(preventDefault).toHaveBeenCalledOnce();
  expect(setRangeText).toHaveBeenCalledExactlyOnceWith('\n', 3, 4, 'end');
  expect(field().value).toBe('one\ntwo');
  expect(savedValue('draft:' + key)).toMatchObject({ text: 'one\ntwo' });
  expect(api.sendPrompt).not.toHaveBeenCalled();
});

it('keeps Enter for editing and sends the typed text with Shift+Enter even with a slash menu open', async () => {
  const useSettings = app.useSettings;
  vi.spyOn(app, 'useSettings').mockImplementation(() => {
    const ctx = useSettings();
    return { ...ctx, settings: { ...ctx.settings, sendKey: 'shiftEnter' } };
  });
  vi.spyOn(api, 'getCommands').mockResolvedValue([]);
  document.getElementById = () => null;
  await mount();
  const field = () => view.root.findByType('textarea').props;
  const type = (value: string) => act(async () => { box.value = value; field().onChange({ target: box }); });
  const press = async (flags = {}) => {
    const nativeEvent = { key: 'Enter', ...flags };
    const preventDefault = vi.fn();
    await act(async () => field().onKeyDown({ ...nativeEvent, nativeEvent, preventDefault, currentTarget: box }));
    return preventDefault;
  };
  await type('안녕');
  expect(await press()).not.toHaveBeenCalled();
  await press({ shiftKey: true, keyCode: 229 });
  await press({ shiftKey: true, repeat: true });
  expect(api.sendPrompt).not.toHaveBeenCalled();
  expect(field().value).toBe('안녕');

  await type('/ren');
  expect(await press()).toHaveBeenCalledOnce();
  expect(field().value).toBe('/rename ');
  await type('/ren');
  expect(await press({ shiftKey: true })).toHaveBeenCalledOnce();
  expect(api.sendPrompt).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ prompt: '/ren' }));
});

const sendButton = () => view.root.findByProps({ className: 'icon-act btn-send' }).props;
const typeMessage = (value: string) => act(async () => {
  box.value = value;
  view.root.findByType('textarea').props.onChange({ target: box });
});

it('still clears an ordinary desktop send immediately and queues the next message', async () => {
  let finish!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise(resolve => {
    finish = () => resolve({ ok: true, auto_sent: true, mode: 'owned' } as never);
  }));
  await mount();
  await typeMessage('first');
  await act(async () => { sendButton().onClick(); });
  expect(readDraft(key)).toBeUndefined();
  await typeMessage('second');
  await act(async () => { sendButton().onClick(); });
  expect(queueEntries(key)).toMatchObject([{ text: 'second' }]);
  await act(async () => finish());
  await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.fork])).toEqual([['first', undefined], ['second', undefined]]);
});

it.each([false, true])('keeps a refused phone message in the outbox (Commands open: %s)', async commands => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  const outbox = phoneOutbox();
  let refuse!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise((_, reject) => {
    refuse = () => reject(new ApiError(403, 'session_not_shared'));
  }));
  await mount(outbox);
  await typeMessage('first');
  await act(async () => { sendButton().onClick(); });
  if (commands) {
    vi.spyOn(menu, 'Menu').mockReturnValue(<></>);
    vi.spyOn(api, 'getCommands').mockResolvedValue([]);
    vi.stubGlobal('requestAnimationFrame', vi.fn());
    document.getElementById = () => null;
    await act(async () => view.root.findByProps({ label: translate('en', 'composer.plus') }).props.onClick());
    await act(async () => view.root.findByType(menu.Menu).props.items.find((i: menu.MenuItem) => i.key === 'slash').onSelect());
  }
  await act(async () => refuse());
  expect(outbox.get()[0]).toMatchObject({ state: 'failed', error: translate('en', 'phoneApp.notShared') });
  expect(view.root.findByType('textarea').props.value).toBe(commands ? '/' : '');
  expect(readDraft(key)).toBeUndefined();
  await act(async () => outbox.retry(outbox.get()[0].id, []));
  expect(vi.mocked(api.sendPrompt).mock.calls[1][0]).toEqual(vi.mocked(api.sendPrompt).mock.calls[0][0]);
});

it('brings the draft back when a command typed over it goes to the queue', async () => {
  vi.spyOn(menu, 'Menu').mockReturnValue(<></>);
  vi.spyOn(api, 'getCommands').mockResolvedValue([{ name: 'review', kind: 'command', scope: 'user', description: '', insert: '/review ' }] as never);
  vi.stubGlobal('requestAnimationFrame', vi.fn());
  document.getElementById = () => null;
  await mount(makeOutbox(), { ...session, status: 'running' } as never);
  await typeMessage('a long draft');
  await act(async () => view.root.findByProps({ label: translate('en', 'composer.plus') }).props.onClick());
  await act(async () => view.root.findByType(menu.Menu).props.items.find((i: menu.MenuItem) => i.key === 'slash').onSelect());
  await typeMessage('/review now');
  await act(async () => { sendButton().onClick(); });
  expect(queueEntries(key)).toMatchObject([{ text: '/review now' }]);
  expect(view.root.findByType('textarea').props.value).toBe('a long draft');
  expect(readDraft(key)?.text).toBe('a long draft');
});

it('keeps a refused phone message and its attachment separate from the next draft', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  const outbox = makeOutbox();
  let refuse!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise((_, reject) => {
    refuse = () => reject(new ApiError(403, 'session_not_shared'));
  }));
  saveDraft(key, 'first', [{ id: 1, path: '/sent.png', preview: '' }]);
  await mount(outbox);
  await act(async () => { sendButton().onClick(); });
  await typeMessage('second');
  await act(async () => refuse());
  expect(outbox.add).toHaveBeenCalledWith('first', expect.stringContaining('/sent.png'), undefined, undefined, false);
  expect(outbox.discard).not.toHaveBeenCalled();
  expect(outbox.failed).toHaveBeenCalledWith(1, expect.stringContaining('not shared'), expect.any(Function));
  expect(readDraft(key)).toEqual({ text: 'second', images: [] });
});

const kept = { id: 1, path: '/attachments/kept.png', preview: '' };
const gone = { id: 2, path: '/attachments/20d002a2-e6a8-44c5-b9b1-b57b02ee42fb--notes.txt', preview: '' };
const attachmentGone = () => new ApiError(400, 'attachment_missing', undefined, {
  error: 'attachment_missing', files: [{ name: gone.path.split('/').at(-1), index: 2 }],
});
const goneText = translate('en', 'composer.attachmentMissing', { names: 'notes.txt' });

it.each([['desktop', null], ['phone', null], ['desktop', 'fork'], ['desktop', 'new']] as const)('gives the draft back when an attachment is gone (%s, %s)', async (where, mode) => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(where === 'phone');
  const outbox = phoneOutbox();
  let refuse!: () => void;
  vi.mocked(mode === 'new' ? api.newSession : api.sendPrompt).mockReturnValueOnce(new Promise<never>((_, reject) => { refuse = () => reject(attachmentGone()); }));
  saveDraft(key, 'look', [kept, gone]);
  if (mode) saveValue('draft-mode:' + key, mode);
  await mount(outbox);
  await act(async () => { sendButton().onClick(); });
  await act(async () => refuse());
  expect(JSON.stringify(view.toJSON())).toContain(goneText);
  expect(view.root.findByType('textarea').props.value).toBe('look');
  expect(readDraft(key)).toEqual({ text: 'look', images: [kept, gone] });
  expect(savedValue('draft-mode:' + key)).toBe(mode ?? undefined);
  // Not a second copy to send again.
  expect(outbox.get()).toEqual([]);
  // The module keeps drafts between tests.
  saveDraft(key, '', []);
});

it('keeps a message whose attachment is gone out of the next draft', async () => {
  const outbox = phoneOutbox();
  let refuse!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise((_, reject) => { refuse = () => reject(attachmentGone()); }));
  saveDraft(key, 'look', [kept, gone]);
  await mount(outbox);
  await act(async () => { sendButton().onClick(); });
  await typeMessage('second');
  await act(async () => refuse());
  expect(readDraft(key)).toEqual({ text: 'second', images: [] });
  expect(outbox.get()).toMatchObject([{ text: 'look', recordText: expect.stringContaining(gone.path) }]);
});

it('keeps a queued message whose attachment is gone', async () => {
  const outbox = phoneOutbox();
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(attachmentGone());
  enqueue(key, message('queued look'));
  await mount(outbox);
  await wait();
  expect(JSON.stringify(view.toJSON())).toContain(goneText);
  expect(outbox.get()).toMatchObject([{ text: 'queued look' }]);
});

it('says in the new session form which attachment is gone', async () => {
  vi.mocked(api.newSession).mockRejectedValueOnce(attachmentGone());
  saveDraft('draft:gone', 'look', [kept, gone]);
  await openPhoneDraft('draft:gone');
  await act(async () => view.root.findByProps({ 'data-start': true }).props.onClick());
  expect(JSON.stringify(view.toJSON())).toContain(goneText);
  expect(readDraft('draft:gone')).toEqual({ text: 'look', images: [kept, gone] });
});

function delaySend(session_id?: string, auto_sent = true) {
  let finish!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise(resolve => {
    finish = () => resolve({ ok: true, auto_sent, session_id, mode: 'owned' } as never);
  }));
  return () => act(async () => finish());
}

it.each(['draft', 'queue'])('consumes a phone fork from the %s before reopening the source', async mode => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  if (mode === 'draft') saveValue('draft-mode:' + key, 'fork');
  else saveQueueMode(key, 'fork');
  const finish = delaySend('branch');
  await mount();
  await typeMessage('branch message');
  await act(async () => { sendButton().onClick(); });
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0].fork).toBe(true);
  await act(async () => view.unmount());
  await mount();
  expect(view.root.findByType('textarea').props.value).toBe('');
  expect(savedValue('draft-mode:' + key)).toBeUndefined();
  expect(savedQueueMode(key)).toBeNull();
  await act(async () => { sendButton().onClick(); });
  expect(api.sendPrompt).toHaveBeenCalledOnce();
  await finish();
  expect(onSwitch).toHaveBeenCalledWith({ provider: 'claude', id: 'branch' });
  await typeMessage('ordinary');
  await act(async () => sendButton().onClick());
  expect(vi.mocked(api.sendPrompt).mock.calls[1][0].fork).toBeUndefined();
});

it('consumes a fork even when the response immediately unmounts the source', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  saveValue('draft-mode:' + key, 'fork');
  vi.mocked(api.sendPrompt).mockResolvedValueOnce({ ok: true, auto_sent: true, session_id: 'branch', mode: 'owned' } as never);
  onSwitch.mockImplementationOnce(() => view.unmount());
  await mount();
  await typeMessage('branch');
  await act(async () => sendButton().onClick());
  expect(savedValue('draft-mode:' + key)).toBeUndefined();
});

const queueFork = () => enqueue(key, { kind: 'command', text: '/fork', command: { name: 'fork', kind: 'app', scope: 'app', description: '', insert: '' }, args: '' });

it.each(['command', 'saved mode'])('keeps a queued fork on the first message while its readiness check waits (%s)', async source => {
  if (source === 'command') queueFork();
  else saveQueueMode(key, 'fork');
  enqueue(key, message('branch'));
  let release!: () => void;
  vi.mocked(api.liveSnapshot).mockImplementation(async () => {
    if (queueEntries(key)[0].text === 'branch') await new Promise<void>(resolve => { release = resolve; });
    throw new ApiError(404, 'not_found');
  });
  await mount();
  expect(queueEntries(key).map(row => row.text)).toEqual(['branch']);
  await typeMessage('ordinary');
  await act(async () => sendButton().onClick());
  expect(api.sendPrompt).not.toHaveBeenCalled();
  await act(async () => release());
  await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.fork])).toEqual([
    ['branch', true], ['ordinary', undefined],
  ]);
});

it.each(['remove', 'send now'])('consumes a waiting fork even before the command runs (%s)', async action => {
  queueFork();
  enqueue(key, message('branch'));
  enqueue(key, message('ordinary'));
  const id = queueEntries(key).find(row => row.text === 'branch')!.id;
  if (action === 'remove') await changeQueued(key, id);
  else {
    const run = vi.fn(async () => {});
    await sendQueuedNow(key, id, () => true, run);
    expect(run).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ payload: expect.objectContaining({ prompt: 'branch', fork: true }) }));
  }
  await mount();
  await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.fork])).toEqual([['ordinary', undefined]]);
});

it('uses a queued fork with no waiting message for the next typed message', async () => {
  queueFork();
  await mount();
  await typeMessage('branch');
  await act(async () => sendButton().onClick());
  expect(api.sendPrompt).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ prompt: 'branch', fork: true }));
});

it.each([true, false])('checks the other window before its storage event arrives (fork available: %s)', async available => {
  if (!available) saveQueueMode(key, 'fork');
  await mount();
  saveQueueMode(key, available ? 'fork' : null);
  await typeMessage('direct');
  await act(async () => sendButton().onClick());
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0].fork).toBe(available || undefined);
  expect(savedQueueMode(key)).toBeNull();
});

it('removes the fork with a queued message blocked by Local session mode', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  queueFork();
  enqueue(key, message('branch'));
  enqueue(key, message('ordinary'));
  const settings = app.useSettings;
  vi.spyOn(app, 'useSettings').mockImplementation(() => {
    const ctx = settings();
    return { ...ctx, settings: { ...ctx.settings, privacy: { ...ctx.settings.privacy, localSessionsOnly: true } } };
  });
  await mount();
  const [blocked] = queueEntries(key);
  expect(blocked).toMatchObject({ text: 'branch', phase: 'claimed' });
  expect(api.sendPrompt).not.toHaveBeenCalled();
  await act(async () => changeQueued(key, blocked.id));
  await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.fork])).toEqual([['ordinary', undefined]]);
  expect(savedQueueMode(key)).toBeNull();
});

it('lists the command typed in full first, then those that begin with it', async () => {
  vi.spyOn(api, 'getCommands').mockResolvedValue(['code-review', 'reviewer', 're', 'prepare'].map(name => ({ name, kind: 'command', scope: 'user', description: '', insert: '/' + name + ' ' })) as never);
  document.getElementById = () => null;
  await mount();
  const names = () => view.root.findAllByProps({ className: 'slash-name' }).map(n => n.children.join(''));
  await typeMessage('/re');
  expect(names()).toEqual(['re', 'rename', 'recap', 'review', 'reviewer', 'code-review', 'prepare']);
  await typeMessage('/review');
  expect(names()).toEqual(['review', 'reviewer', 'code-review']);
});

it('says nothing more once a summary was asked for, but keeps the reason it failed', async () => {
  vi.spyOn(menu, 'Menu').mockReturnValue(null as never);
  const compact = vi.spyOn(api, 'compactSession').mockResolvedValue({ ok: true } as never);
  await mount();
  await act(async () => view.root.findByProps({ label: translate('en', 'composer.plus') }).props.onClick());
  const run = () => act(async () => view.root.findByType(menu.Menu).props.items.find((i: menu.MenuItem) => i.key === 'compact').onSelect());
  const note = () => view.root.findByType(ComposerFooter).props.note;
  await run();
  expect(compact).toHaveBeenCalledOnce();
  expect(note()).toBeNull();
  compact.mockRejectedValueOnce(new ApiError(409, 'not_compacted'));
  await run();
  expect(note()).toEqual({ tone: 'error', text: translate('en', 'ctx.notCompacted') });
});

const settingsDiffer = () => new ApiError(400, 'turn_settings_differ', undefined, { error: 'turn_settings_differ', sent: false });
const working = { ...session, status: 'running' as const } as typeof session;
const turn = (running: boolean) => ({ version: 1, segment: 0, text: '', running, done: !running }) as never;

it.each([false, true])('puts a message for other settings than the running turn\'s in the queue (phone: %s)', async onPhone => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(onPhone);
  vi.mocked(api.liveSnapshot).mockResolvedValue(turn(true));
  let refuse!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise((_, reject) => { refuse = () => reject(settingsDiffer()); }));
  const outbox = phoneOutbox();
  await mount(outbox, working);
  await typeMessage('first');
  await act(async () => { sendButton().onClick(); });
  await typeMessage('second');
  await act(async () => { sendButton().onClick(); });
  await act(async () => refuse());
  await wait();
  // In the order they were written, and nothing that looks lost or failed.
  expect(queueEntries(key).map(e => [e.text, e.phase])).toEqual([['first', 'waiting'], ['second', 'waiting']]);
  expect(outbox.get()).toEqual([]);
  expect(api.sendPrompt).toHaveBeenCalledOnce();
  // The turn ended: the message starts the next one.
  vi.mocked(api.liveSnapshot).mockResolvedValue(turn(false));
  await act(async () => { view.update(<SessionComposer session={session} activeRun={false} title="Fixture" outbox={outbox} onSwitch={onSwitch}
    getHistory={() => []} feed={createLiveStore()} refreshBoard={vi.fn()} />); });
  await wait(); await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => p.prompt)).toEqual(['first', 'first', 'second']);
  expect(queueEntries(key)).toEqual([]);
});

it('lets a queued message wait when the turn it was to join runs with other settings, and joins it when told to', async () => {
  vi.mocked(api.liveSnapshot).mockResolvedValue(turn(true));
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(settingsDiffer());
  const outbox = phoneOutbox();
  enqueue(key, { ...message('follow up'), joinTurn: true });
  const [{ id }] = queueEntries(key);
  await mount(outbox, working);
  await wait();
  expect(queueEntries(key)).toMatchObject([{ id, text: 'follow up', phase: 'waiting', joinTurn: false }]);
  expect(outbox.get()).toEqual([]);
  expect(api.sendPrompt).toHaveBeenCalledOnce();
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0].join).toBeUndefined();
  const join = () => view.root.findAllByType('button').find(b => b.props.title === translate('en', 'composer.queueJoinNowTip'))!.props.onClick();
  // It cannot take it at all (a permission mode that needs a new process): it goes on waiting.
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new ApiError(400, 'the session must be idle', undefined, { sent: false }));
  await act(async () => join());
  expect(queueEntries(key)).toMatchObject([{ id, phase: 'waiting', joinTurn: false }]);
  expect(JSON.stringify(view.toJSON())).toContain('the session must be idle');
  await act(async () => join());
  expect(vi.mocked(api.sendPrompt).mock.calls[2][0]).toMatchObject({ prompt: 'follow up', join: true, receipt: { id } });
  expect(queueEntries(key)).toEqual([]);
  expect(outbox.get()).toMatchObject([{ text: 'follow up', state: 'sent' }]);
});

it('keeps a message that would end background tasks, and sends it when they ended or when told to', async () => {
  const running = new ApiError(400, 'background_tasks_running', undefined, { error: 'background_tasks_running', sent: false });
  const tasks = (n: number) => vi.mocked(api.liveSnapshot).mockResolvedValue({ version: 1, segment: 0, text: '', running: false, done: true, background_tasks: n } as never);
  const sent = () => vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.join, p.end_tasks]);
  const sendNow = () => view.root.findAllByType('button').filter(b => b.props.title === translate('en', 'composer.queueEndTasksTip'));
  tasks(1);
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(running);
  const outbox = phoneOutbox();
  await mount(outbox);
  await typeMessage('other model');
  await act(async () => { sendButton().onClick(); });
  await wait(); await wait();
  // Neither lost, failed nor sent again and again.
  expect(queueEntries(key)).toMatchObject([{ text: 'other model', phase: 'waiting', tasks: true }]);
  expect(outbox.get()).toEqual([]);
  expect(sent()).toEqual([['other model', undefined, undefined]]);
  expect(JSON.stringify(view.toJSON())).toContain(translate('en', 'composer.queueWait.tasks'));
  await act(async () => sendNow()[0].props.onClick());
  expect(sent().slice(1)).toEqual([['other model', undefined, true]]);
  expect(queueEntries(key)).toEqual([]);

  // One behind another in the queue is asked about as well, not sent with the old settings.
  vi.mocked(api.sendPrompt).mockClear().mockRejectedValueOnce(running).mockRejectedValueOnce(running);
  await act(async () => { enqueue(key, message('first')); enqueue(key, message('second')); });
  await wait();
  await act(async () => view.root.findAllByType('button').find(b => b.props.title === translate('en', 'composer.sendNowTip'))!.props.onClick());
  expect(sent()).toEqual([['first', undefined, undefined], ['second', undefined, undefined]]);
  expect(sendNow()).toHaveLength(2);
  // They ended by themselves.
  tasks(0);
  await wait(); await wait(); await wait();
  expect(sent().slice(2)).toEqual([['first', undefined, undefined], ['second', undefined, undefined]]);
  expect(queueEntries(key)).toEqual([]);
});

it('says a message the server refused was not sent, also after a restart', async () => {
  const outbox = phoneOutbox();
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new ApiError(400, 'The folder is gone.', undefined, { error: 'The folder is gone.', sent: false }));
  await mount(outbox);
  await typeMessage('refused');
  await act(async () => { sendButton().onClick(); });
  const [row] = outbox.get();
  expect(row).toMatchObject({ text: 'refused', state: 'failed', error: 'The folder is gone.', copy: false });
  // Nothing says what became of this one.
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new ApiError(0, 'network error'));
  await typeMessage('lost');
  await act(async () => { sendButton().onClick(); });
  expect(outbox.get()[1]).toMatchObject({ text: 'lost', state: 'unconfirmed' });
  const reopened = createPendingOutbox();
  reopened.restore(outbox.get());
  expect(reopened.get()).toMatchObject([{ state: 'failed', error: 'The folder is gone.', copy: true }, { state: 'unconfirmed' }]);
  await act(async () => outbox.retry(row.id, []));
  expect(outbox.get()[0].state).toBe('sent');
});

it('tells standard speed from no speed chosen', async () => {
  let fast: string | undefined;
  vi.spyOn(app, 'useSessionMeta').mockImplementation(() => ({ meta: { [key]: { fast } }, baseline: undefined, update: vi.fn(), updateMany: vi.fn() }));
  await mount();
  await typeMessage('as it runs');
  await act(async () => sendButton().onClick());
  await act(async () => view.unmount());
  fast = '';
  await mount();
  await typeMessage('standard');
  await act(async () => sendButton().onClick());
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => p.fast)).toEqual([undefined, '']);
});

it('tells a model and effort set back to default from ones never chosen', async () => {
  let chosen = {};
  vi.spyOn(app, 'useSessionMeta').mockImplementation(() => ({ meta: { [key]: chosen }, baseline: undefined, update: vi.fn(), updateMany: vi.fn() }));
  for (chosen of [{}, { model: '', effort: '' }]) {
    if (view) await act(async () => view.unmount());
    await mount();
    await typeMessage('next');
    await act(async () => sendButton().onClick());
  }
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.model, p.effort])).toEqual([[undefined, undefined], ['', '']]);
});

it.each(['branch', 'takeover'])('keeps the choice a new session was started with (%s)', async how => {
  const update = vi.fn();
  vi.spyOn(app, 'useSessionMeta').mockImplementation(() => ({ meta: { [key]: { model: 'haiku', effort: 'low', fast: '' } }, baseline: undefined, update, updateMany: vi.fn() }));
  vi.mocked(api.sendPrompt).mockResolvedValueOnce({ ok: true, auto_sent: true, session_id: 'branch', mode: 'owned' } as never);
  if (how === 'branch') saveValue('draft-mode:' + key, 'fork');
  await mount(makeOutbox(), how === 'branch' ? session : { ...session, managed: false, writer: 'alive' } as typeof session);
  await typeMessage('go on there');
  await act(async () => sendButton().onClick());
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0]).toMatchObject({ fork: true, model: 'haiku' });
  expect(update).toHaveBeenCalledExactlyOnceWith('claude:branch', { model: 'haiku', effort: 'low' });
});

it.each(['', 'existing'])('copies an offline phone fork back into a "%s" draft', async existing => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new Error('offline'));
  saveValue('draft-mode:' + key, 'fork');
  await act(async () => {
    view = create(<Pane paneRef={session} session={session} index={0} count={1} focused={false} boardReady showClose
      getSessions={() => [session]} onFocus={vi.fn()} onClose={vi.fn()} onSwitch={onSwitch} onOpenBranch={vi.fn()} refreshBoard={vi.fn()} />,
      { createNodeMock: el => el.type === 'textarea' ? box : null });
  });
  await typeMessage('branch');
  await act(async () => sendButton().onClick());
  const { pending, onRetry } = view.root.findByType(Transcript).props;
  const row = pending.at(-1);
  expect(row.state).toBe('unconfirmed');
  await typeMessage(existing);
  await act(async () => onRetry(row.id));
  await act(async () => sendButton().onClick());
  const after = view.root.findByType(Transcript).props;
  await act(async () => { for (const p of after.pending) after.onDiscard(p.id); });
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.fork])).toEqual([
    ['branch', true], [existing ? 'existing\n\nbranch' : 'branch', existing ? undefined : true],
  ]);
});

it('sends an unconfirmed message again in place of the old one, leaving the draft alone', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new Error('offline'));
  await act(async () => {
    view = create(<Pane paneRef={session} session={session} index={0} count={1} focused={false} boardReady showClose
      getSessions={() => [session]} onFocus={vi.fn()} onClose={vi.fn()} onSwitch={onSwitch} onOpenBranch={vi.fn()} refreshBoard={vi.fn()} />,
      { createNodeMock: el => el.type === 'textarea' ? box : null });
  });
  await typeMessage('lost');
  await act(async () => sendButton().onClick());
  const props = () => view.root.findByType(Transcript).props;
  const row = props().pending.at(-1);
  expect(row.state).toBe('unconfirmed');
  await typeMessage('next thought');
  await act(async () => props().onRetry(row.id));
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => p.prompt)).toEqual(['lost', 'lost']);
  expect(props().pending.map((p: { id: number }) => p.id)).not.toContain(row.id);
  expect(props().pending.filter((p: { text: string }) => p.text === 'lost').length).toBeLessThanOrEqual(1);
  expect(view.root.findByType('textarea').props.value).toBe('next thought');
  await act(async () => { for (const p of props().pending) props().onDiscard(p.id); });
  await typeMessage('');
});

it.each([['phone', false], ['phone', true], ['desktop', false]] as const)('copies a message refused for a missing attachment back (%s, queued: %s)', async (where, queued) => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(where === 'phone');
  let refuse!: () => void;
  vi.mocked(api.sendPrompt).mockReturnValueOnce(new Promise((_, reject) => { refuse = () => reject(attachmentGone()); }));
  const prompt = `look\n\n[Attached file: ${gone.path}]`;
  if (queued) enqueue(key, { ...message('look'), payload: { ...message('look').payload, prompt } });
  await act(async () => {
    view = create(<Pane paneRef={session} session={session} index={0} count={1} focused={false} boardReady showClose
      getSessions={() => [session]} onFocus={vi.fn()} onClose={vi.fn()} onSwitch={onSwitch} onOpenBranch={vi.fn()} refreshBoard={vi.fn()} />,
      { createNodeMock: el => el.type === 'textarea' ? box : null });
  });
  if (queued) await wait();
  else {
    await typeMessage(prompt);
    await act(async () => { sendButton().onClick(); });
  }
  await typeMessage('second');
  await act(async () => refuse());
  const { pending, onRetry, onDiscard } = view.root.findByType(Transcript).props;
  const row = pending.at(-1);
  // Refused for certain, with the reason; sending the same again could only be refused again.
  expect(row).toMatchObject({ state: 'failed', error: goneText, copy: true });
  await act(async () => onRetry(row.id));
  expect(api.sendPrompt).toHaveBeenCalledOnce();
  expect(view.root.findByType('textarea').props.value).toBe(`second\n\n${prompt}`);
  await act(async () => onDiscard(row.id));
  await typeMessage('');
});

it('applies a refused queued /fork only to its first message and its retry', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new ApiError(403, 'local_session_creation'));
  const outbox = phoneOutbox();
  queueFork();
  enqueue(key, message('branch'));
  enqueue(key, message('ordinary'));
  await mount(outbox);
  await wait(); await wait();
  expect(outbox.get()[0]).toMatchObject({ state: 'failed', error: translate('en', 'phoneApp.noCreation') });
  await act(async () => outbox.retry(outbox.get()[0].id, []));
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => [p.prompt, p.fork])).toEqual([
    ['branch', true], ['ordinary', undefined], ['branch', true],
  ]);
  expect(savedQueueMode(key)).toBeNull();
  expect(queueEntries(key)).toEqual([]);
});

it('keeps a phone fork as a draft when Local session mode is already known', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  const settings = app.useSettings;
  let localSessionsOnly = false;
  vi.spyOn(app, 'useSettings').mockImplementation(() => {
    const ctx = settings();
    return { ...ctx, settings: { ...ctx.settings, privacy: { ...ctx.settings.privacy, localSessionsOnly } } };
  });
  saveValue('draft-mode:' + key, 'fork');
  await mount();
  expect(badge()).toHaveLength(1);
  localSessionsOnly = true;
  box.value = 'for the branch';
  await act(async () => view.root.findByType('textarea').props.onChange({ target: box }));
  await act(async () => sendButton().onClick());
  expect(api.sendPrompt).not.toHaveBeenCalled();
  expect(view.root.findByType('textarea').props.value).toBe(box.value);
  expect(readDraft(key)?.text).toBe(box.value);
  expect(savedValue('draft-mode:' + key)).toBe('fork');
  expect(JSON.stringify(view.toJSON())).toContain('Local session mode');
  expect(onSwitch).not.toHaveBeenCalled();
});

it('leaves a refused phone fork in the outbox for retry without consuming the next draft', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  saveValue('draft-mode:' + key, 'fork');
  vi.mocked(api.sendPrompt).mockRejectedValueOnce(new ApiError(403, 'local_session_creation'));
  const outbox = phoneOutbox();
  await mount(outbox);
  await typeMessage('branch');
  await act(async () => sendButton().onClick());
  expect(outbox.get()[0]).toMatchObject({ state: 'failed', error: translate('en', 'phoneApp.noCreation') });
  expect(readDraft(key)).toBeUndefined();
  expect(badge()).toHaveLength(0);
  await typeMessage('next');
  await act(async () => outbox.retry(outbox.get()[0].id, []));
  expect(vi.mocked(api.sendPrompt).mock.calls[1][0]).toMatchObject({ prompt: 'branch', fork: true });
  expect(readDraft(key)?.text).toBe('next');
});

it.each([false, true])('blocks an unchanged Antigravity draft across remounts but queues edits (phone: %s)', async onPhone => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(onPhone);
  const source = { ...session, provider: 'antigravity' as const };
  const agy = 'antigravity:' + source.id;
  const finish = delaySend();
  await mount(undefined, source);
  await typeMessage('first');
  await act(async () => { sendButton().onClick(); });
  for (const reopen of [false, true]) {
    if (reopen) {
      await act(async () => view.unmount());
      await mount(undefined, source);
    }
    const field = view.root.findByType('textarea').props;
    expect(field.value).toBe('first');
    expect(sendButton().disabled).toBe(true);
    const nativeEvent = { key: 'Enter' };
    await act(async () => {
      field.onKeyDown({ ...nativeEvent, nativeEvent, currentTarget: box, preventDefault: vi.fn() });
      sendButton().onClick();
    });
    expect(queueEntries(agy)).toEqual([]);
    expect(api.sendPrompt).toHaveBeenCalledOnce();
  }
  await typeMessage('edited');
  expect(sendButton().disabled).toBeFalsy();
  await act(async () => { sendButton().onClick(); });
  expect(queueEntries(agy)).toMatchObject([{ text: 'edited' }]);
  await finish();
  await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls.map(([p]) => p.prompt)).toEqual(['first', 'edited']);
});

it.each([true, false])('settles the reopened Antigravity draft (delivered: %s)', async delivered => {
  const source = { ...session, provider: 'antigravity' as const };
  const finish = delaySend(undefined, delivered);
  await mount(undefined, source);
  await typeMessage('first');
  await act(async () => { sendButton().onClick(); });
  await act(async () => view.unmount());
  await mount(undefined, source);
  await finish();
  expect(view.root.findByType('textarea').props.value).toBe(delivered ? '' : 'first');
  expect(sendButton().disabled).toBe(delivered);
});

// What another window stores shows up here at once, but its event may come later or not at all.
it('sends a waiting message as the branch another window switched to', async () => {
  await mount();
  saveQueueMode(key, 'fork');
  await act(async () => { enqueue(key, message('for the branch')); });
  await wait(); await wait();
  expect(api.sendPrompt).toHaveBeenCalledOnce();
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0]).toMatchObject({ prompt: 'for the branch', fork: true });
  // Used up, for every window.
  expect(savedQueueMode(key)).toBeNull();
  expect(queueEntries(key)).toEqual([]);
});

it('starts the new conversation another window switched to, with what was picked there', async () => {
  await mount();
  saveQueueMode(key, 'new');
  saveValue('draft-permission:' + key, { picked: { mode: 'plan' } });
  await act(async () => { enqueue(key, message('for the new one')); });
  await wait(); await wait(); await wait();
  expect(api.sendPrompt).not.toHaveBeenCalled();
  expect(api.newSession).toHaveBeenCalledOnce();
  expect(vi.mocked(api.newSession).mock.calls[0][0]).toMatchObject({ prompt: 'for the new one', permission: { mode: 'plan' } });
  expect(savedQueueMode(key)).toBeNull();
});

it('does not branch again once another window has used the mode up', async () => {
  saveQueueMode(key, 'fork');
  await mount();
  expect(badge()).toHaveLength(1);
  saveQueueMode(key, null);
  await act(async () => { enqueue(key, message('stays here')); });
  await wait(); await wait();
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0]).toMatchObject({ prompt: 'stays here' });
  expect(vi.mocked(api.sendPrompt).mock.calls[0][0].fork).toBeUndefined();
  expect(badge()).toHaveLength(0);
});

it('gives the draft its own mode back when the queue is done with its own', async () => {
  saveValue('draft:' + key, { text: 'my draft', images: [] });
  saveValue('draft-mode:' + key, 'new');
  saveValue('draft-permission:' + key, { picked: { mode: 'plan' } });
  box.value = 'my draft';
  await mount();
  const before = badge();
  saveQueueMode(key, 'fork');
  await tell('queue-mode:' + key);
  expect(badge()).not.toEqual(before);
  saveQueueMode(key, null);
  await tell('queue-mode:' + key);
  expect(badge()).toEqual(before);
  expect(savedValue('draft-mode:' + key)).toBe('new');
  expect(savedValue('draft-permission:' + key)).toMatchObject({ picked: { mode: 'plan' } });
});
