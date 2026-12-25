import type { ReactNode } from 'react';
import { act, create, type ReactTestInstance, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi, type MockInstance } from 'vitest';
import { api, ApiError } from '../api';
import type { LineNote } from '../lib/diff';
import type { ReviewResp } from '../types';
import { ReviewPanel } from './Review';

vi.mock('./ui', async (original) => ({
  ...await original<typeof import('./ui')>(),
  ConfirmDialog: ({ disabled, onConfirm, children }: { disabled?: boolean; onConfirm: () => void; children: ReactNode }) =>
    <div role="dialog">{children}<button disabled={disabled} onClick={onConfirm}>Confirm</button></div>,
}));

const file = (path: string, body: string, start = 1) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -${start},1 +${start},9 @@\n${body}`;
const omitted = (path: string) => `diff --git a/${path} b/${path}\nnew file mode 100644\n@@ -0,0 +0,0 @@ Content omitted (binary)\n`;
const state = (path: string, over = {}) => ({ path, staged: ' ', unstaged: 'M', untracked: false, ...over });
const answer = (diff: string, over: Partial<ReviewResp> = {}): ReviewResp =>
  ({ repo: true, cwd: '/r', branch: 'topic', commit: 'a'.repeat(40), diff, truncated: false, files: [state('a.ts')], ...over });

const OLD = answer(file('a.ts', ' const a = 1;\n+const b = 2;\n'));
const NEW = answer(file('a.ts', '+top\n+top2\n const a = 1;\n+const b = 2;\n'));

let view: ReactTestRenderer;
let page: EventTarget;
let load: MockInstance<typeof api.getReview>;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  page = new EventTarget();
  vi.stubGlobal('window', page);
  load = vi.spyOn(api, 'getReview').mockResolvedValue(OLD);
  vi.spyOn(api, 'getGit').mockResolvedValue({ branch: 'topic', gh: false, ahead: 0, behind: 0, pr: null });
});
afterEach(async () => {
  await act(async () => view.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const later = <T,>() => { let done!: (v: T) => void; let fail!: (e: unknown) => void; const promise = new Promise<T>((a, b) => { done = a; fail = b; }); return { promise, done, fail }; };
const panel = (running: boolean, notes?: Map<string, LineNote>) =>
  <ReviewPanel pane={{ provider: 'codex', id: 'test' }} title="Test" onInsert={insert} running={running} notes={notes} onNotes={notes && vi.fn()} />;
const insert = vi.fn();
const open = async (running = false, notes?: Map<string, LineNote>, options?: Parameters<typeof create>[1]) => act(async () => {
  view = create(panel(running, notes), options);
  await import('../lib/highlight');
});
const render = async (running: boolean) => act(async () => view.update(panel(running)));
const focus = async () => act(async () => { page.dispatchEvent(new Event('focus')); });
const text = (node: ReactTestInstance | string): string => typeof node === 'string' ? node : node.children.map(text).join('');
const buttons = (label: string) => view.root.findAll(n => n.type === 'button' && text(n).trim() === label);
const button = (label: string) => buttons(label)[0];
const area = (value: string) => act(async () => view.root.findByType('select').props.onChange({ target: { value } }));
const noteBox = () => view.root.findAll(n => n.type === 'textarea' && n.props['aria-label'] === 'Add a note on this line');
const addNote = async (n: number) => act(async () => view.root.findAll(b => b.type === 'button' && b.props.className === 'diff-note-btn')[n].props.onClick());
const type = async (value: string) => act(async () => noteBox()[0].props.onChange({ target: { value } }));
/** The line the note editor is under. */
const under = () => {
  const rows = view.root.findAllByType('tr');
  return text(rows[rows.findIndex(r => r.props.className === 'diff-note-row') - 1]);
};

it('loads again when a turn ends and blocks the buttons until the new diff is shown', async () => {
  await open(true);
  expect(button('Stage').props.disabled).toBe(true);
  const next = later<ReviewResp>();
  load.mockReturnValue(next.promise);
  await render(false);
  expect(load).toHaveBeenCalledTimes(2);
  expect(button('Stage').props.disabled).toBe(true);
  expect(button('Commit all').props.disabled).toBe(true);
  await act(async () => next.done(NEW));
  expect(text(view.root)).toContain('top2');
  expect(button('Stage').props.disabled).toBe(false);
  expect(button('Commit all').props.disabled).toBe(false);
});

it('loads when the window gets the focus back, once at a time and not during a turn or an operation', async () => {
  await open();
  const shown = JSON.stringify(view.toJSON());
  const first = later<ReviewResp>();
  load.mockReturnValueOnce(first.promise);
  await focus();
  await focus();
  await focus();
  expect(load).toHaveBeenCalledTimes(2);
  // What was asked for meanwhile is loaded once, after it.
  await act(async () => first.done(structuredClone(OLD)));
  expect(load).toHaveBeenCalledTimes(3);
  expect(JSON.stringify(view.toJSON())).toBe(shown);
  // Nothing changed: nor was the branch bar asked again.
  expect(api.getGit).toHaveBeenCalledTimes(1);

  await render(true);
  await focus();
  expect(load).toHaveBeenCalledTimes(3);
  await render(false);
  expect(load).toHaveBeenCalledTimes(4);

  const commit = later<{ commit: string }>();
  vi.spyOn(api, 'gitCommit').mockReturnValue(commit.promise);
  await act(async () => button('Commit all').props.onClick());
  await focus();
  expect(load).toHaveBeenCalledTimes(4);
  await act(async () => commit.done({ commit: 'abc' }));
  expect(load).toHaveBeenCalledTimes(5);
});

it('keeps the note being written with its line, the closed files and the commit message', async () => {
  load.mockResolvedValue(answer(OLD.diff + file('b.ts', '+bbb\n'), { files: [state('a.ts'), state('b.ts')] }));
  await open(true);
  const message = () => view.root.findAll(n => n.type === 'textarea' && n.props['aria-label'] === 'Commit message')[0];
  await act(async () => message().props.onChange({ target: { value: 'My message' } }));
  await act(async () => view.root.findAll(n => n.type === 'button' && n.props.className === 'review-file-head')[1].props.onClick());
  await addNote(1);
  await type('why 2?');
  expect(under()).toContain('const b = 2;');

  load.mockResolvedValue(answer(NEW.diff + file('b.ts', '+bbb\n+ccc\n'), { files: [state('a.ts'), state('b.ts')] }));
  await render(false);
  expect(text(view.root)).toContain('top2');
  expect(under()).toContain('const b = 2;');
  expect(noteBox()[0].props.value).toBe('why 2?');
  expect(message().props.value).toBe('My message');
  expect(text(view.root)).not.toContain('ccc');

  // Its line is gone: the text is still there, and is saved.
  load.mockResolvedValue(answer(file('a.ts', '+other\n')));
  await focus();
  expect(noteBox()[0].props.value).toBe('why 2?');
  await act(async () => button('Save').props.onClick());
  await act(async () => button('Put 1 note in the message').props.onClick());
  expect(insert.mock.lastCall![0]).toContain('a.ts:2 (line changed since this note)\n  `const b = 2;`\n  why 2?');
});

it('keeps what is shown when a later load fails, says so and stays blocked until one works', async () => {
  await open();
  await addNote(1);
  await type('draft');
  load.mockRejectedValue(new ApiError(400, 'git_timeout'));
  await focus();
  expect(text(view.root)).toContain('const b = 2;');
  expect(noteBox()[0].props.value).toBe('draft');
  expect(text(view.root)).toContain('may be out of date. The server took too long');
  expect(text(view.root)).not.toContain('git_timeout');
  expect(button('Stage').props.disabled).toBe(true);
  load.mockResolvedValue(OLD);
  await focus();
  expect(text(view.root)).not.toContain('out of date');
  expect(button('Stage').props.disabled).toBe(false);
});

it('keeps the line being read in its place', async () => {
  // The first line in view, before and after two lines came above it.
  const row = (at: string, top: number) => ({ dataset: { at }, getBoundingClientRect: () => ({ top, bottom: top + 20 }) });
  let rows = [row('a.ts', 60), row('a.ts:1', 85), row('a.ts:2', 105)];
  const list = { scrollTop: 40, querySelectorAll: () => rows, getBoundingClientRect: () => ({ top: 100, bottom: 400 }) };
  await open(false, undefined, { createNodeMock: el => (el.props as { className?: string }).className === 'review-files' ? list : null });
  const next = later<ReviewResp>();
  load.mockReturnValue(next.promise);
  await focus();
  await act(async () => { const done = next.promise.then(() => { rows = [row('a.ts', 60), row('a.ts:3', 125), row('a.ts:4', 145)]; }); next.done(NEW); await done; });
  expect(list.scrollTop).toBe(80);
});

it('leaves blocks and notes of other files alone when a new file is not shown', async () => {
  load.mockResolvedValue(answer(OLD.diff + omitted('shot.png'), { files: [state('a.ts'), state('shot.png', { unstaged: '?', untracked: true })] }));
  const note = (path: string, code: string): LineNote => ({ path, line: 2, removed: false, code, note: 'n ' + path });
  await open(false, new Map([['a.ts:2', note('a.ts', 'gone')], ['shot.png:2', note('shot.png', 'was text')]]));
  expect(text(view.root)).toContain('Content omitted (binary)');
  expect(text(view.root)).not.toContain('only the first part');
  await act(async () => button('Put 2 notes in the message').props.onClick());
  const sent = insert.mock.lastCall![0];
  expect(sent).toContain('a.ts:2 (line changed since this note)');
  // Not known: the content is not there to compare with.
  expect(sent).toContain('shot.png:2\n');
  await area('unstaged');
  expect(buttons('Stage')).toHaveLength(3);
});

it('acts on every block of a cut diff but the last one', async () => {
  load.mockResolvedValue(answer(OLD.diff + file('b.ts', '+one\n') + '@@ -9,1 +9,9 @@\n+cut he', { truncated: true, files: [state('a.ts'), state('b.ts')] }));
  const note = (path: string): LineNote => ({ path, line: 2, removed: false, code: 'gone', note: 'n' });
  await open(false, new Map(['a.ts', 'b.ts', 'c.ts'].map(p => [p + ':2', note(p)])));
  expect(text(view.root)).toContain('Notes on lines that have changed (1)');
  await area('unstaged');
  // Two files and two whole blocks.
  expect(buttons('Stage')).toHaveLength(4);
});

const TWO = [state('a.ts'), state('b.ts')];
const B = file('b.ts', '+bbb\n');
const question = () => view.root.findAll(n => n.type === 'div' && n.props.role === 'dialog');
const confirm = () => act(async () => button('Confirm').props.onClick());

it('closes the question about discarding a file when that file changed meanwhile, and says so', async () => {
  const discard = vi.spyOn(api, 'gitFiles').mockResolvedValue({ backups: [] });
  load.mockResolvedValue(answer(OLD.diff + B, { files: TWO }));
  await open();
  await act(async () => button('Discard').props.onClick());
  // Another file is not what was asked about.
  load.mockResolvedValue(answer(OLD.diff + file('b.ts', '+bbb\n+ccc\n'), { files: TWO }));
  await focus();
  expect(text(view.root)).toContain('ccc');
  expect(question()).toHaveLength(1);

  load.mockResolvedValue(answer(NEW.diff + B, { files: TWO }));
  await focus();
  expect(question()).toHaveLength(0);
  expect(text(view.root)).toContain('a.ts: This has changed since it was shown.');

  // Its changes are gone altogether.
  await act(async () => button('Discard').props.onClick());
  load.mockResolvedValue(answer(B, { files: [state('b.ts')] }));
  await focus();
  expect(question()).toHaveLength(0);
  expect(discard).not.toHaveBeenCalled();
});

it('sends what was shown of the file with a discard, for changes the page has not seen', async () => {
  const discard = vi.spyOn(api, 'gitFiles').mockRejectedValue(new ApiError(400, 'file_changed'));
  load.mockResolvedValue(answer(OLD.diff + B, { files: TWO }));
  await open();
  await area('unstaged');
  await act(async () => button('Discard').props.onClick());
  await confirm();
  expect(discard).toHaveBeenCalledExactlyOnceWith('codex', 'test', 'discard', ['a.ts'], { area: 'unstaged', shown: OLD.diff });
  expect(question()).toHaveLength(0);
  expect(text(view.root)).toContain('This has changed since it was shown.');
});

it.each([
  ['behind the cut', { truncated: true, files: [state('z.ts', { stamp: '1' })] }, ''],
  ['at the cut', { truncated: true, files: [state('z.ts', { stamp: '1' })] }, file('z.ts', '+start')],
  ['left out', { files: [state('z.ts', { unstaged: '?', untracked: true, stamp: '1' })] }, omitted('z.ts')],
])('discards a file whose content is %s only as it was listed', async (_, over, diff) => {
  const discard = vi.spyOn(api, 'gitFiles').mockResolvedValue({ backups: [] });
  load.mockResolvedValue(answer(diff, over));
  await open();
  await act(async () => button('Discard').props.onClick());
  // Saved meanwhile: the diff says nothing about it.
  load.mockResolvedValue(answer(diff, { ...over, files: [{ ...over.files[0], stamp: '2' }] }));
  await focus();
  expect(question()).toHaveLength(0);
  expect(text(view.root)).toContain('z.ts: This has changed since it was shown.');
  await act(async () => button('Discard').props.onClick());
  await confirm();
  expect(discard).toHaveBeenCalledExactlyOnceWith('codex', 'test', 'discard', ['z.ts'],
    { ...(diff && { area: 'all', shown: diff }), stamps: { 'z.ts': '2' } });
});

it('goes on asking about a file that was saved with the same content', async () => {
  const listed = (stamp: string) => answer(OLD.diff, { files: [state('a.ts', { stamp })] });
  const discard = vi.spyOn(api, 'gitFiles').mockResolvedValue({ backups: [] });
  load.mockResolvedValue(listed('1'));
  await open();
  await act(async () => button('Discard').props.onClick());
  load.mockResolvedValue(listed('2'));
  await focus();
  expect(question()).toHaveLength(1);
  await confirm();
  expect(discard).toHaveBeenCalledExactlyOnceWith('codex', 'test', 'discard', ['a.ts'], { area: 'all', shown: OLD.diff });
});

it('asks nothing of the server once it is closed', async () => {
  const commit = later<{ commit: string }>();
  vi.spyOn(api, 'gitCommit').mockReturnValue(commit.promise);
  await open();
  await act(async () => button('Commit all').props.onClick());
  await act(async () => view.update(<></>));
  await act(async () => commit.done({ commit: 'abc' }));
  await focus();
  expect(load).toHaveBeenCalledTimes(1);
  expect(api.getGit).toHaveBeenCalledTimes(1);
});

it('says in words why an operation was refused', async () => {
  await open();
  vi.spyOn(api, 'gitFiles').mockRejectedValue(new ApiError(400, 'not_changed'));
  await act(async () => button('Stage').props.onClick());
  expect(text(view.root)).toContain('has changed since');
  expect(text(view.root)).not.toContain('not_changed');
});
