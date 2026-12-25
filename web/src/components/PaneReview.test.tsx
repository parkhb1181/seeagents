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

const asked = async () => {
  const send = vi.spyOn(api, 'sendPrompt').mockResolvedValue({ ok: true, auto_sent: true } as never);
  await open();
  await press('Draft commit message');
  return send.mock.lastCall![0].prompt;
};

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
