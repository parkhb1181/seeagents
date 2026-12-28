import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { beforeEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../api';
import { translate } from '../i18n';
import { allSessions, sessionKey } from '../lib/status';
import * as app from '../state/app';
import { buildBoard } from '../mock/fixtures';
import type { BoardSession } from '../types';
import { RewindDialog, workingBeside } from './RewindDialog';

vi.mock('./ui', () => ({ Dialog: ({ children }: { children: ReactNode }) => <div>{children}</div> }));

const board = (sessions: BoardSession[] = []) => ({ data: { groups: { running: sessions } } }) as unknown as ReturnType<typeof app.useBoard>;
beforeEach(() => { vi.spyOn(app, 'useBoard').mockReturnValue(board()); });

it('starts a branch with the choice of its session, and keeps it there', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  // The model is the session's own, the effort was set back to default.
  const session = { ...allSessions(buildBoard())[0], status: 'done' as const, model: 'haiku', effort: 'high' };
  const update = vi.fn();
  vi.spyOn(app, 'useSessionMeta').mockReturnValue({ meta: { [sessionKey(session)]: { effort: '', fast: 'fast' } }, baseline: undefined, update, updateMany: vi.fn() });
  vi.spyOn(api, 'getCheckpoints').mockResolvedValue({ repo: true, conversation: true, checkpoints: [] });
  const rewind = vi.spyOn(api, 'rewindSession').mockResolvedValue({ session_id: 'branch' } as never);
  const target = { offset: 1, text: 'again', at: '' };
  let view!: ReactTestRenderer;
  await act(async () => { view = create(<RewindDialog session={session} target={target} messages={[target]} onClose={vi.fn()} onBranch={vi.fn()} />); });
  await act(async () => view.root.findAllByType('button').at(-1)!.props.onClick());
  expect(rewind.mock.calls[0][2].conversation).toMatchObject({ model: 'haiku', effort: '', fast: 'fast' });
  expect(update).toHaveBeenCalledExactlyOnceWith(session.provider + ':branch', { model: 'haiku', fast: 'fast' });
  await act(async () => view.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('says in words that the session is open somewhere else', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(api, 'getCheckpoints').mockResolvedValue({ repo: true, conversation: true, checkpoints: [] });
  vi.spyOn(api, 'rewindSession').mockRejectedValue(new ApiError(409, 'session_busy'));
  const session = { ...allSessions(buildBoard())[0], status: 'done' as const };
  const target = { offset: 1, text: 'again', at: '' };
  let view!: ReactTestRenderer;
  await act(async () => { view = create(<RewindDialog session={session} target={target} messages={[target]} onClose={vi.fn()} onBranch={vi.fn()} />); });
  await act(async () => view.root.findAllByType('button').at(-1)!.props.onClick());
  const shown = JSON.stringify(view.toJSON());
  expect(shown).toContain(translate('en', 'apiError.sessionBusy'));
  expect(shown).not.toContain('session_busy');
  await act(async () => view.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('reads the preview again when the files changed, and restores what it then shows', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const session = { ...allSessions(buildBoard())[0], status: 'done' as const, cwd: '/w' };
  const other = { ...session, id: 'other', title: 'The other one', status: 'running' as const };
  vi.mocked(app.useBoard).mockReturnValue(board([other]));
  vi.spyOn(api, 'getCheckpoints').mockResolvedValue({ repo: true, conversation: true,
    checkpoints: [{ n: 1, kind: 'rewind', at: 1, prompt_hash: '', partial: false, skipped: 0 }], unavailable: 'large_untracked_file; file: data/big.db' });
  const preview = vi.spyOn(api, 'previewCheckpoint').mockResolvedValueOnce({ tree: 'old', files: [], total: 1 })
    .mockResolvedValue({ tree: 'new', files: [{ path: 'late.ts', change: 'remove' }], total: 2 });
  const rewind = vi.spyOn(api, 'rewindSession').mockRejectedValueOnce(new ApiError(400, 'preview_changed'))
    .mockResolvedValue({ restored: { undo: 2, written: 1, removed: 0, failed: ['x'] }, session_id: null, error: 'restore_incomplete' });
  let view!: ReactTestRenderer;
  await act(async () => { view = create(<RewindDialog session={session} target={null} messages={[]} onClose={vi.fn()} onBranch={vi.fn()} />); });
  const shown = () => JSON.stringify(view.toJSON());
  const confirm = () => act(async () => view.root.findAllByType('button').at(-1)!.props.onClick());
  expect(shown()).toContain('The other one');
  expect(shown()).toContain('data/big.db');
  expect(shown()).not.toContain('large_untracked_file');
  await confirm();
  expect(preview).toHaveBeenCalledTimes(2);
  expect(shown()).toContain(translate('en', 'rewind.err.changed'));
  expect(shown()).toContain('late.ts');
  expect(shown()).not.toContain('preview_changed');
  await confirm();
  expect(rewind.mock.calls.map(call => call[2].expected_tree)).toEqual(['old', 'new']);
  expect(shown()).toContain(translate('en', 'rewind.err.incomplete'));
  expect(shown()).not.toContain('restore_incomplete');
  await act(async () => view.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('counts only sessions at work on the same files', () => {
  const at = (id: string, cwd: string | null, status = 'running') => ({ provider: 'codex', id, cwd, status }) as BoardSession;
  const own = at('own', '/repo/web', 'done');
  const all = [own, at('same', '/repo/web/'), at('above', '/repo'), at('asks', '/repo/web/src', 'needs'),
    at('idle', '/repo/web', 'done'), at('beside', '/repo/website'), at('tree', '/repo/web/.claude/worktrees/x'), at('none', null)];
  expect(workingBeside(all, own).map(s => s.id)).toEqual(['same', 'above', 'asks']);
  // One Windows folder, written three ways.
  const windows = at('own', 'C:\\Repo\\app', 'done');
  const others = [at('slash', 'c:/repo/app'), at('long', '\\\\?\\C:\\Repo\\app\\src'), at('other', 'D:\\Repo\\app')];
  expect(workingBeside(others, windows).map(s => s.id)).toEqual(['slash', 'long']);
  const share = at('own', '\\\\Server\\Share\\Repo', 'done');
  expect(workingBeside([at('share', '\\\\server\\share\\repo\\src'), at('unc', '\\\\?\\UNC\\server\\share\\repo')], share)).toHaveLength(2);
});
