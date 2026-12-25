import { ApiError } from '../api';
import type { WorktreeCreated, WorktreeEntry, WorktreeListing, WorktreeSetupJob } from '../types';

const repos = new Map<string, WorktreeListing>();
const jobs = new Map<string, WorktreeSetupJob>();
const entry = (path: string, branch: string, main = false): WorktreeEntry => ({
  path, branch, main, head: 'aabbccdd', locked: null, prunable: null, ahead: 0, behind: 0,
  changed: 0, unpushed: 0, merged: false, last_activity: Date.now(), subject: 'Initial commit',
});
export function mockWorktrees(method: string, seg: string[], q: URLSearchParams, data: Record<string, unknown>) {
  if (seg[1] === 'setup' && method === 'GET') {
    const job = jobs.get(seg[2]);
    if (!job) throw new ApiError(404, 'not_found');
    return job;
  }
  const cwd = String(data.cwd ?? q.get('cwd') ?? '');
  if (!cwd) throw new ApiError(400, 'bad_folder');
  let listing = [...repos.values()].find(r => r.root === cwd || r.worktrees.some(e => e.path === cwd));
  if (!listing) {
    listing = {
      root: cwd, base: 'main', branches: ['main', 'develop'],
      setup: { sources: ['.seeagents.json'], copy: ['.env'], run: ['npm ci'], trusted: false, error: null },
      worktrees: [
        entry(cwd, 'main', true),
        { ...entry(cwd + '.worktrees/feature', 'feature'), ahead: 2, changed: 1, unpushed: 2 },
        { ...entry(cwd + '.worktrees/done', 'done'), merged: true, last_activity: Date.now() - 45 * 86400000 },
        { ...entry(cwd + '.worktrees/missing', 'missing'), prunable: 'missing directory' },
      ],
    };
    repos.set(cwd, listing);
  }
  if (method === 'GET') return { ...listing, base: q.get('base') ?? 'main', worktrees: [...listing.worktrees] };
  if (seg[1] === 'prune') {
    const pruned = listing.worktrees.filter(e => e.prunable !== null).map(e => e.path);
    listing.worktrees = listing.worktrees.filter(e => !pruned.includes(e.path));
    return { ok: true, pruned };
  }
  if (seg[1] === 'remove') {
    const e = listing.worktrees.find(e => e.path === data.path);
    if (!e || e.main) throw new ApiError(400, 'not_a_worktree');
    if (!data.force && (e.changed || e.unpushed)) throw new ApiError(409, 'worktree_unsafe');
    listing.worktrees = listing.worktrees.filter(w => w !== e);
    return { ok: true, branch_deleted: false, branch_note: null };
  }
  if (seg[1] === 'setup') {
    if (!listing.setup.trusted && !data.approve) throw new ApiError(409, 'setup_not_approved');
    listing.setup = { ...listing.setup, trusted: true };
    const job: WorktreeSetupJob = { id: String(jobs.size + 1), path: String(data.path), commands: listing.setup.run, step: 0, done: false, ok: null, output: '$ npm ci\n' };
    jobs.set(job.id, job);
    setTimeout(() => jobs.set(job.id, { ...job, done: true, ok: true, output: '$ npm ci\nInstalled dependencies.\n' }), 1500);
    return job;
  }
  let name = String(data.name ?? '');
  if (!name || !/^[a-z0-9][a-z0-9._/-]*$/i.test(name)) throw new ApiError(400, 'bad_worktree_name');
  if (listing.branches.includes(name)) {
    if (!data.auto) throw new ApiError(409, 'branch_exists');
    let n = 2;
    while (listing.branches.includes(`${name}-${n}`)) n++;
    name += `-${n}`;
  }
  const path = listing.root + '.worktrees/' + name.replaceAll('/', '+');
  listing.worktrees.push(entry(path, name));
  listing.branches.push(name);
  const created: WorktreeCreated = { path, cwd: path, folder_missing: null, branch: name, copied: ['.env'], skipped: [], setup: listing.setup };
  if (listing.setup.trusted) created.setup_job = mockWorktrees('POST', ['worktrees', 'setup'], q, { cwd, path, approve: false }) as WorktreeSetupJob;
  return created;
}
