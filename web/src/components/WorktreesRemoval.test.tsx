import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import type { WorktreeEntry } from '../types';
import { WorktreesDialog } from './Worktrees';

vi.mock('./ui', () => ({ Dialog: ({ children }: { children: ReactNode }) => <div>{children}</div> }));

const entry = (path: string, main = false): WorktreeEntry => ({
  path, branch: path, head: 'abcd', main, locked: null, prunable: null, ahead: 0, behind: 0,
  changed: 0, unpushed: 0, merged: true, last_activity: 1, subject: null,
});
const listing = {
  root: '/r', base: 'main', branches: ['main'], worktrees: [entry('/r', true), entry('/w')],
  setup: { sources: [], copy: [], run: [], trusted: false, error: null },
};
let calls: { url: string; body?: { force?: boolean } }[];
let answers: Record<string, (() => Response | Promise<Response>)[]>;
let view: ReactTestRenderer | undefined;

beforeEach(() => {
  vi.useFakeTimers();
  calls = [];
  answers = {};
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    calls.push({ url, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const next = answers[url]?.shift();
    if (next) return next();
    return Response.json(url === '/api/board' ? { groups: {} } : listing);
  });
});
afterEach(async () => {
  await act(async () => view?.unmount());
  view = undefined;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const text = () => JSON.stringify(view!.toJSON());
const settle = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const press = async (label: string) => {
  const button = view!.root.findAllByType('button').find(b => [b.props.children].flat().includes(label) || b.props['aria-label'] === label);
  expect(button, label).toBeDefined();
  await act(async () => { button!.props.onClick({ currentTarget: null }); await vi.advanceTimersByTimeAsync(0); });
};
const open = async () => {
  await act(async () => { view = create(<WorktreesDialog cwd="/r" sessions={[]} onOpen={() => {}} onClose={() => {}} />); });
  await settle();
};
const removals = () => calls.filter(c => c.url === '/api/worktrees/remove').map(c => c.body?.force);
const submodules = () => Response.json(
  { error: 'worktree_unsafe', changed: 0, unpushed: 0, ignored: [], submodules: true }, { status: 409 });

it('offers force for submodules only after saying what is lost', async () => {
  answers['/api/worktrees/remove'] = [submodules, () => Response.json({ ok: true })];
  await open();
  await press('Remove · /w');
  await press('Remove');
  expect(removals()).toEqual([false]);
  expect(text()).toContain('Commits made inside them are lost with it');
  expect(text()).not.toContain('Changes, ignored files');
  await press('Force remove');
  expect(removals()).toEqual([false, true]);
});

it('never forces submodules in a batch', async () => {
  answers['/api/worktrees/remove'] = [submodules];
  await open();
  await act(async () => view!.root.findByProps({ type: 'checkbox' }).props.onChange());
  await act(async () => view!.root.findAllByType('button').find(b => String(b.props.children).startsWith('Delete selected'))!.props.onClick({ currentTarget: null }));
  await press('Remove');
  expect(removals()).toEqual([false]);
  expect(text()).toContain('It has Git submodules; not removed');
  expect(text()).not.toContain('Force remove');
});

it('waits for a long removal, saying so, also over a lost answer', async () => {
  let finish: (r: Response) => void = () => {};
  answers['/api/worktrees/remove'] = [() => Response.json({ pending: 'p1' }, { status: 202 })];
  answers['/api/worktrees/pending/p1'] = [
    () => Response.json({ pending: 'p1' }, { status: 202 }),
    () => { throw new TypeError('Load failed'); },
    () => new Promise<Response>(r => { finish = r; }),
  ];
  await open();
  await press('Remove · /w');
  await press('Remove');
  await settle(5000);
  expect(text()).toContain('Still working');
  expect(text()).not.toContain('Removed 1');
  finish(Response.json({ ok: true }));
  await settle();
  expect(text()).toContain('Removed 1 worktree(s)');
  expect(text()).not.toContain('Still working');
  expect(removals()).toEqual([false]);
});

it('ends the wait with the answer of the work', async () => {
  answers['/api/worktrees'] = [() => Response.json({ pending: 'p2' }, { status: 202 })];
  answers['/api/worktrees/pending/p2'] = [() => Response.json({ error: 'git_timeout' }, { status: 400 })];
  await expect(api.createWorktree('/r', 'x')).rejects.toThrow('git_timeout');
});
