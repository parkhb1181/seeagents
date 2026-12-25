import { createElement } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { reviewDraft } from '../lib/reviewNotes';
import { GitBar } from './GitBar';

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it('commits against the reviewed checkout and keeps the draft while refreshing a mismatch', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const revision = { branch: 'topic', commit: 'a'.repeat(40) };
  const status = vi.spyOn(api, 'getGit').mockResolvedValue({ branch: 'other', gh: false, ahead: 0, behind: 0, pr: null });
  const post = vi.fn(async () => Response.json({ error: 'push_changed' }, { status: 400 }));
  vi.stubGlobal('fetch', post);
  const draft = reviewDraft();
  let view!: ReactTestRenderer;
  await act(async () => {
    view = create(createElement(GitBar, { pane: { provider: 'codex', id: 'test' }, title: 'Test',
      dirty: true, revision: { ...revision, repo: true, cwd: '', diff: '', truncated: false }, onInsert: vi.fn(), draft }));
  });
  const field = () => view.root.findByType('textarea');
  await act(async () => field().props.onChange({ target: { value: 'My draft' } }));
  await act(async () => view.root.findByProps({ className: 'git-commit' }).findAllByType('button').at(-1)!.props.onClick());
  expect(JSON.parse(vi.mocked(fetch).mock.calls[0][1]!.body as string)).toEqual({ ...revision, message: 'My draft', staged_only: false });
  expect(field().props.value).toBe('My draft');
  expect(status).toHaveBeenCalledTimes(2);
  expect(draft.get().done).toBe(1);
  expect(view.root.findByProps({ className: 'inline-error small' }).children.join('')).toMatch(/branch.*commit/i);
  await act(async () => view.unmount());
});
