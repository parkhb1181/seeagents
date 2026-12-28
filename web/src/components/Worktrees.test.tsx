import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { cleanupCandidate, lastActivity, sessionsForWorktree, WorktreeRows, WorktreeSetup, LostWorkNote } from './Worktrees';
import type { BoardSession, WorktreeEntry, WorktreeListing } from '../types';

const now = 2_000_000_000_000;
const row = (path: string, extra: Partial<WorktreeEntry> = {}): WorktreeEntry => ({
  path, branch: 'feature', head: 'abcd', main: false, locked: null, prunable: null,
  ahead: 3, behind: 2, changed: 1, unpushed: 3, merged: false,
  last_activity: now - 31 * 86400000, subject: null, ...extra,
});
const session = (cwd: string, extra: Partial<BoardSession> = {}) => ({
  cwd, id: cwd, provider: 'codex', status: 'done', writer: 'absent',
  title: 'Test session', updated_at: new Date(now).toISOString(), ...extra,
}) as BoardSession;

describe('worktree management rows', () => {
  it('links nested working directories to the closest worktree only', () => {
    const root = row('/repo', { main: true });
    const nested = row('/repo/sub');
    const sessions = [session('/repo'), session('/repo/sub/src'), session('/repo-other')];
    expect(sessionsForWorktree(root, [root, nested], sessions)).toEqual([sessions[0]]);
    expect(sessionsForWorktree(nested, [root, nested], sessions)).toEqual([sessions[1]]);
  });

  it('uses session activity and excludes active, locked, missing and main checkouts', () => {
    const old = row('/repo/a');
    expect(cleanupCandidate(old, [], 30, now)).toBe(true);
    expect(lastActivity(old, [session(old.path)])).toBe(now);
    expect(cleanupCandidate(old, [session(old.path)], 30, now)).toBe(false);
    expect(cleanupCandidate({ ...old, merged: true }, [], 365, now)).toBe(true);
    expect(cleanupCandidate({ ...old, merged: true }, [session(old.path, { writer: 'alive' })], 30, now)).toBe(false);
    for (const extra of [{ main: true }, { locked: '' }, { prunable: 'missing' }]) {
      expect(cleanupCandidate({ ...old, ...extra }, [], 30, now)).toBe(false);
    }
  });

  it('renders branch, counts, linked session, and no mutation controls on phone', () => {
    const listing: WorktreeListing = {
      root: '/repo', base: 'main', branches: ['main'],
      worktrees: [row('/repo/work', { merged: true })],
      setup: { sources: [], copy: [], run: [], trusted: false, error: null },
    };
    const props = {
      listing, sessions: [session('/repo/work')], days: 30, selected: new Set<string>(),
      onSelect: () => {}, onRemove: () => {}, onOpen: () => {}, busy: false,
    };
    const phone = renderToStaticMarkup(createElement(WorktreeRows, { ...props, readOnly: true }));
    expect(phone).toContain('feature');
    expect(phone).toContain('Changed: 1');
    expect(phone).toContain('Not in base/remotes: 3');
    expect(phone).toContain('Test session');
    expect(phone).not.toContain('type="checkbox"');
    expect(phone).not.toContain('class="icon-btn wt-remove"');
    const desktop = renderToStaticMarkup(createElement(WorktreeRows, { ...props, readOnly: false }));
    expect(desktop).toContain('type="checkbox"');
    expect(desktop).toContain('aria-label="Remove · feature"');
  });
});

it('tells how to get the content of Git LFS files', () => {
  const setup = { sources: [], copy: [], run: [], trusted: false, error: null };
  const skipped = ['not_ignored', 'lfs_pointer'].map(reason => ({ path: 'a.bin', reason }));
  const html = renderToStaticMarkup(<WorktreeSetup cwd="/r" created={{ path: '/w', branch: 'x', copied: [], skipped, setup }} />);
  expect(html).toContain('a.bin — Git LFS files like this one');
  expect(html).toContain('Run git lfs pull in');
});

it('names what only the worktree has before it is removed by force', () => {
  const html = renderToStaticMarkup(<LostWorkNote counts={{ changed: 2, unpushed: 0, ignored: ['data/', '.env'] }} />);
  expect(html).toContain('data/, .env');
  expect(renderToStaticMarkup(<LostWorkNote counts={{ changed: 2, unpushed: 0 }} />)).not.toContain('Ignored by Git');
});
