import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api, ApiError } from '../api';
import { translate } from '../i18n';
import { allSessions, sessionKey } from '../lib/status';
import * as app from '../state/app';
import { buildBoard } from '../mock/fixtures';
import { RewindDialog } from './RewindDialog';

vi.mock('./ui', () => ({ Dialog: ({ children }: { children: ReactNode }) => <div>{children}</div> }));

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
