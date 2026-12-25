import { afterEach, beforeEach, expect, it, vi, type MockInstance } from 'vitest';
import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api, ApiError } from '../api';
import { allSessions } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import type { BoardSession, ChatEvent } from '../types';
import { Pane } from './Pane';
import { PaneHeader } from './PaneHeader';
import { ReviewPanel } from './Review';
import { SessionComposer } from './SessionComposer';

vi.mock('./Transcript', () => ({ Transcript: () => null }));
vi.mock('./PaneHeader', () => ({ PaneHeader: () => null }));
vi.mock('./SessionComposer', () => ({ SessionComposer: () => null, selRunning: () => false }));
vi.mock('./ui', async (original) => ({
  ...await original<typeof import('./ui')>(),
  Dialog: ({ children }: { children: ReactNode }) => <div role="dialog">{children}</div>,
}));
const chat = vi.hoisted(() => ({ events: [] as unknown[] }));
vi.mock('./sessionEvents', () => ({ useSessionEvents: () => ({ ...chat, synced: false, refresh() {} }) }));

const [one, two] = allSessions(buildBoard()).filter(s => s.provider !== 'antigravity')
  .map((s): BoardSession => ({ ...s, managed: true, status: 'done', limit: undefined }));
const DIRTY = { repo: true, cwd: '/r', branch: 'topic', commit: 'a'.repeat(40), truncated: false,
  diff: 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,1 +1,2 @@\n const a = 1;\n+const b = 2;\n',
  files: [{ path: 'a.ts', staged: ' ', unstaged: 'M', untracked: false }] };

let view: ReactTestRenderer;
let load: MockInstance<typeof api.getReview>;
beforeEach(() => {
  chat.events = [];
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('location', new URL('http://localhost/'));
  vi.stubGlobal('window', Object.assign(new EventTarget(), { setInterval, clearInterval, setTimeout, clearTimeout }));
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hasFocus: () => false }));
  vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')));
  load = vi.spyOn(api, 'getReview').mockResolvedValue(DIRTY);
  vi.spyOn(api, 'getGit').mockResolvedValue({ branch: 'topic', gh: true, ahead: 1, behind: 0, pr: null });
});
afterEach(async () => {
  await act(async () => view.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const pane = (session: BoardSession) => <Pane paneRef={session} session={session} index={0} count={1} focused={false} boardReady showClose
  getSessions={() => [session]} onFocus={vi.fn()} onClose={vi.fn()} onSwitch={vi.fn()} onOpenBranch={vi.fn()} refreshBoard={vi.fn()} />;
const toggle = () => act(async () => { view.root.findByType(PaneHeader).props.onToggleReview(); await import('./Review'); });
const open = async () => {
  await act(async () => { view = create(pane(one)); });
  await toggle();
};
const fields = (label: string) => view.root.findAll(n => (n.type === 'textarea' || n.type === 'input') && n.props['aria-label'] === label);
const type = (label: string, value: string) => act(async () => fields(label)[0].props.onChange({ target: { value } }));
const text = (node: { children: unknown[] }): string => node.children.map(c => typeof c === 'string' ? c : text(c as never)).join('');
const press = (label: string) => act(async () => view.root.findAll(n => n.type === 'button' && text(n).trim() === label)[0].props.onClick());
const NOTE = 'Add a note on this line';

it('keeps the commit message and the note being written while the review is closed', async () => {
  await open();
  await type('Commit message', 'My message');
  await act(async () => view.root.findAll(n => n.type === 'button' && n.props.className === 'diff-note-btn')[1].props.onClick());
  await type(NOTE, 'why 2?');
  await toggle();
  // Closed: gone from the page, and nothing is loaded.
  expect(view.root.findAllByType(ReviewPanel)).toHaveLength(0);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(load).toHaveBeenCalledTimes(1);
  await toggle();
  expect(load).toHaveBeenCalledTimes(2);
  expect(fields('Commit message')[0].props.value).toBe('My message');
  expect(fields(NOTE)[0].props.value).toBe('why 2?');
  // Cancelled: the next note starts empty.
  await press('Cancel');
  await toggle();
  await toggle();
  expect(fields(NOTE)).toHaveLength(0);

  // Another session in the same place has none of it.
  await act(async () => view.update(pane(two)));
  expect(fields('Commit message')[0].props.value).toBe('');
});

it('keeps the pull request text until it is opened', async () => {
  load.mockResolvedValue({ ...DIRTY, diff: '', files: [] });
  await open();
  await press('Push and open a PR');
  await type('PR title', 'My title');
  await type('PR description', 'My body');
  await toggle();
  await toggle();
  expect(fields('PR title')[0].props.value).toBe('My title');
  expect(fields('PR description')[0].props.value).toBe('My body');

  const to = { branch: 'topic', commit: 'a'.repeat(40), remote: 'origin', url: 'https://example.invalid/r.git', target: 'refs/heads/topic' };
  vi.spyOn(api, 'gitPushTarget').mockResolvedValue(to);
  vi.spyOn(api, 'gitPush').mockResolvedValue({ ok: true });
  const sent = vi.spyOn(api, 'gitPr').mockResolvedValue({ url: 'https://example.invalid/pull/1' });
  const last = () => act(async () => view.root.findAll(n => n.type === 'button' && text(n).trim() === 'Push and open a PR').at(-1)!.props.onClick());
  await last();
  await last();
  expect(sent).toHaveBeenCalledExactlyOnceWith(one.provider, one.id, 'My title', 'My body', to);
  // The next one does not start with the text of this one.
  await press('Push and open a PR');
  expect(fields('PR title')[0].props.value).not.toBe('My title');
  expect(fields('PR description')[0].props.value).toBe('');
});

const buttons = (label: string) => view.root.findAll(n => n.type === 'button' && text(n).trim() === label);
const LEFT = 'uncommitted changes stay on this computer';

it('pushes a commit while other changes are left, and says that they stay', async () => {
  const to = { branch: 'topic', commit: 'a'.repeat(40), remote: 'origin', url: 'https://example.invalid/r.git', target: 'refs/heads/topic' };
  vi.spyOn(api, 'gitPushTarget').mockResolvedValue(to);
  const push = vi.spyOn(api, 'gitPush').mockResolvedValue({ ok: true });
  await open();
  expect(buttons('Push and open a PR')).toHaveLength(1);
  await press('Push');
  expect(text(view.root as never)).toContain(LEFT);
  expect(buttons('Push').at(-1)!.props.disabled).toBeFalsy();
  await act(async () => buttons('Push').at(-1)!.props.onClick());
  expect(push).toHaveBeenCalledExactlyOnceWith(one.provider, one.id, to);
  // Nothing left over: nothing to say about it.
  load.mockResolvedValue({ ...DIRTY, diff: '', files: [] });
  await toggle();
  await toggle();
  await press('Push');
  expect(text(view.root as never)).toContain('https://example.invalid/r.git');
  expect(text(view.root as never)).not.toContain(LEFT);
});

it('shows what the server said about a refused push in lines of its own', async () => {
  const said = '[remote rejected] (rule violations)\n- Push cannot contain secrets\n     path: a.ts:4';
  const to = { branch: 'topic', commit: 'a'.repeat(40), remote: 'origin', url: 'https://example.invalid/r.git', target: 'refs/heads/topic' };
  vi.spyOn(api, 'gitPushTarget').mockResolvedValue(to);
  vi.spyOn(api, 'gitPush').mockRejectedValue(new ApiError(400, `push_refused; git: ${said}`));
  await open();
  await press('Push');
  await act(async () => buttons('Push').at(-1)!.props.onClick());
  expect(text(view.root.findByProps({ className: 'inline-error small' }) as never)).toBe('The remote repository refused the push. Resolve the reason below, then push again.');
  expect(text(view.root.findByType('pre') as never)).toBe(said);
  // Gone with the message at the next try.
  await press('Push');
  expect(view.root.findAllByType('pre')).toHaveLength(0);
});

it.each(['MERGED', 'CLOSED', 'OPEN'])('offers another pull request only for commits after a finished one (%s)', async state => {
  const pr = { number: 7, title: 'x', state, url: 'https://example.invalid/pull/7', checks: [], new_commits: false };
  const git = { branch: 'topic', gh: true, ahead: 0, behind: 0 };
  vi.mocked(api.getGit).mockResolvedValue({ ...git, pr });
  await open();
  expect(buttons('Push and open a PR')).toHaveLength(0);
  if (state === 'OPEN') return;
  vi.mocked(api.getGit).mockResolvedValue({ ...git, pr: { ...pr, new_commits: true } });
  await toggle();
  await toggle();
  expect(buttons('Push and open a PR')).toHaveLength(1);
  expect(text(view.root as never)).toContain('#7');
});

const pressable = (label: string) => !view.root.findAll(n => n.type === 'button' && text(n).trim() === label)[0].props.disabled;
const shown = () => text(view.root as never);
const commit = () => {
  let done!: (v: { commit: string }) => void, fail!: (e: unknown) => void;
  vi.spyOn(api, 'gitCommit').mockReturnValue(new Promise((yes, no) => { done = yes; fail = no; }));
  return { done: () => act(async () => done({ commit: 'abc1234' })), fail: () => act(async () => fail(new Error('hook says no'))) };
};

it('shows in a review opened again that a commit still runs, and how it ended', async () => {
  const running = commit();
  await open();
  await press('Commit all');
  await toggle();
  await toggle();
  expect(pressable('Commit all')).toBe(false);
  expect(pressable('Draft commit message')).toBe(false);
  expect(shown()).toContain('Running');
  expect(load).toHaveBeenCalledTimes(2);
  load.mockResolvedValue({ ...DIRTY, diff: '', files: [], commit: 'b'.repeat(40) });
  await running.done();
  expect(load).toHaveBeenCalledTimes(3);
  expect(shown()).not.toContain('Running');
  expect(shown()).toContain('abc1234');
  expect(shown()).not.toContain('const b = 2;');
  expect(pressable('Push')).toBe(true);
  // Seen: it does not come back.
  await toggle();
  await toggle();
  expect(shown()).not.toContain('abc1234');
});

it('shows once why a commit was refused while the review was closed', async () => {
  const running = commit();
  await open();
  await press('Commit all');
  await toggle();
  await running.fail();
  expect(load).toHaveBeenCalledTimes(1);
  await toggle();
  expect(shown()).toContain('hook says no');
  expect(pressable('Commit all')).toBe(true);
  expect(load).toHaveBeenCalledTimes(2);
  await toggle();
  await toggle();
  expect(shown()).not.toContain('hook says no');
});

it('loads again when a commit ends before the review opened again has loaded', async () => {
  const running = commit();
  await open();
  await press('Commit all');
  await toggle();
  let first!: (r: typeof DIRTY) => void;
  load.mockReturnValueOnce(new Promise(done => { first = done; }));
  await toggle();
  load.mockResolvedValue({ ...DIRTY, diff: '', files: [] });
  await running.done();
  await act(async () => first(DIRTY));
  expect(shown()).not.toContain('const b = 2;');
  expect(shown()).toContain('abc1234');
});

it('asks about a push that was being prepared when the review was closed', async () => {
  load.mockResolvedValue({ ...DIRTY, diff: '', files: [] });
  let found!: (to: never) => void;
  vi.spyOn(api, 'gitPushTarget').mockReturnValue(new Promise(done => { found = done; }));
  await open();
  await press('Push');
  await toggle();
  await toggle();
  await act(async () => found({ branch: 'topic', commit: 'c'.repeat(40), remote: 'origin', url: 'https://example.invalid/r.git', target: 'refs/heads/topic' } as never));
  expect(shown()).toContain('https://example.invalid/r.git');
  await toggle();
  await toggle();
  expect(shown()).not.toContain('https://example.invalid/r.git');
});

it('shows nothing of a running commit in another session', async () => {
  const running = commit();
  await open();
  await press('Commit all');
  await act(async () => view.update(pane(two)));
  expect(pressable('Commit all')).toBe(true);
  const loads = load.mock.calls.length;
  await running.fail();
  expect(shown()).not.toContain('hook says no');
  expect(load).toHaveBeenCalledTimes(loads);
});

it('puts a log that arrives late only in the message of its own session', async () => {
  const checks = [{ name: 'test', bucket: 'fail', link: '', run_id: '7' }];
  vi.mocked(api.getGit).mockResolvedValue({ branch: 'topic', gh: true, ahead: 0, behind: 0, pr: { number: 1, title: 'x', state: 'OPEN', url: 'https://example.invalid/pull/1', checks } } as never);
  let found!: (v: { log: string }) => void;
  vi.spyOn(api, 'failedLog').mockImplementation(() => new Promise(done => { found = done; }));
  const inserted = () => view.root.findByType(SessionComposer).props.insert?.text ?? '';
  const send = () => act(async () => view.root.findAll(n => n.type === 'button' && text(n).includes('test')).at(-1)!.props.onClick());
  await open();
  await send();
  await toggle();
  await act(async () => found({ log: 'first log' }));
  expect(inserted()).toContain('first log');
  await toggle();
  await send();
  await act(async () => view.update(pane(two)));
  await act(async () => found({ log: 'second log' }));
  expect(inserted()).not.toContain('second log');
});

const asked = async () => {
  const send = vi.spyOn(api, 'sendPrompt').mockResolvedValue({ ok: true, auto_sent: true } as never);
  await open();
  await press('Draft commit message');
  return send.mock.lastCall![0].prompt;
};

it('asks for a draft without naming settings, so the session keeps its process', async () => {
  await asked();
  const sent = vi.mocked(api.sendPrompt).mock.lastCall![0];
  expect([sent.model, sent.effort, sent.fast]).toEqual([undefined, undefined, undefined]);
});

it('fills in a draft that is answered while the review is closed', async () => {
  const prompt = await asked();
  const tag = /seeagents-draft-[a-z0-9]+-[a-z0-9]+/.exec(prompt)![0];
  await toggle();
  chat.events = [
    { kind: 'user', text: prompt, offset: 1 }, { kind: 'assistant', text: '```' + tag + '\nDrafted\n```', offset: 2 },
  ] as ChatEvent[];
  await act(async () => view.update(pane({ ...one })));
  await toggle();
  expect(fields('Commit message')[0].props.value).toBe('Drafted');
  expect(fields('Commit message')[0].props.readOnly).toBe(false);
});

it('does not wait for a draft whose request failed while the review was closed', async () => {
  let fail!: (e: unknown) => void;
  vi.spyOn(api, 'sendPrompt').mockReturnValue(new Promise((_, no) => { fail = no; }));
  await open();
  await press('Draft commit message');
  await toggle();
  await toggle();
  expect(fields('Commit message')[0].props.readOnly).toBe(true);
  await act(async () => fail(new ApiError(0, 'Failed to fetch')));
  expect(fields('Commit message')[0].props.readOnly).toBe(false);
});
