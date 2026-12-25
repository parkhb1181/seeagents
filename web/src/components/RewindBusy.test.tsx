import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api, ApiError } from '../api';
import { translate } from '../i18n';
import { allSessions } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import { RewindDialog } from './RewindDialog';

vi.mock('./ui', () => ({ Dialog: ({ children }: { children: ReactNode }) => <div>{children}</div> }));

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
