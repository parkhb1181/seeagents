import type { GitStatus, ReviewResp, ReviewArea, PrComment, PushTarget } from '../types';
import { parseDiff } from '../lib/diff';

const diffs = [
  'diff --git a/src/review.ts b/src/review.ts\n--- a/src/review.ts\n+++ b/src/review.ts\n@@ -1,3 +1,4 @@\n export function review() {\n-  return null;\n+  const result = readChanges();\n+  return result;\n }\n@@ -20,2 +21,3 @@\n export function finish() {\n+  return true;\n }\n',
  'diff --git a/README.md b/README.md\nnew file mode 100644\n--- /dev/null\n+++ b/README.md\n@@ -0,0 +1,2 @@\n+# Review workflow\n+Stage changes before committing.\n',
];
type Part = { path: string; header: string; raw: string; state: 'staged' | 'unstaged' | 'removed' };
const sessions = new Map<string, { parts: Part[]; ahead: number; pr: GitStatus['pr'] }>();
function state(key: string) {
  let s = sessions.get(key);
  if (!s) {
    s = {
      parts: diffs.flatMap((diff) => parseDiff(diff).flatMap((file) => file.hunks.map((h) => ({
        path: file.path, header: diff.slice(0, diff.indexOf('@@')), raw: h.raw, state: 'unstaged' as const,
      })))),
      ahead: 1,
      pr: null,
    };
    sessions.set(key, s);
  }
  return s;
}

export function mockGit(key: string, route: string, area: ReviewArea, data: Record<string, unknown>, cwd: string): unknown {
  const s = state(key);
  if (route === 'diff') {
    const files: NonNullable<ReviewResp['files']> = [];
    let diff = '';
    for (const path of new Set(s.parts.map((p) => p.path))) {
      const parts = s.parts.filter((p) => p.path === path && p.state !== 'removed');
      if (!parts.length) continue;
      const staged = parts.some((p) => p.state === 'staged');
      const unstaged = parts.some((p) => p.state === 'unstaged');
      const untracked = path === 'README.md' && !staged;
      files.push({ path, staged: staged ? (path === 'README.md' ? 'A' : 'M') : ' ', unstaged: untracked ? '?' : unstaged ? 'M' : ' ', untracked });
      const visible = parts.filter((p) => area === 'all' || p.state === area);
      if (visible.length) diff += visible[0].header + visible.map((p) => p.raw).join('');
    }
    return { cwd, repo: true, branch: 'feature/review', commit: 'abc1234def5678', diff, truncated: false, files } satisfies ReviewResp;
  }
  if (route === 'git') return { branch: 'feature/review', gh: true, ahead: s.ahead, behind: 0, pr: s.pr } satisfies GitStatus;
  if (route === 'files' || route === 'hunk') {
    const paths = route === 'hunk' ? [data.path] : data.paths as string[];
    for (const p of s.parts) {
      if (!paths.includes(p.path) || (route === 'hunk' && data.hunk !== p.raw)) continue;
      if (p.state === 'unstaged' && data.action === 'stage') p.state = 'staged';
      else if (p.state === 'staged' && data.action === 'unstage') p.state = 'unstaged';
      else if (p.state === 'unstaged' && data.action === 'discard') p.state = 'removed';
    }
    return { backups: data.action === 'discard' ? ['/demo/Trash/change.discarded'] : [] };
  }
  if (route === 'commit') {
    for (const p of s.parts) if (!data.staged_only || p.state === 'staged') p.state = 'removed';
    s.ahead++;
    return { commit: 'abc1234' };
  }
  if (route === 'push' && !data.commit) return { branch: 'feature/review', commit: 'abc1234def5678', remote: 'origin', url: 'https://github.com/example/review.git', target: 'refs/heads/feature/review' } satisfies PushTarget;
  if (route === 'push') { s.ahead = 0; return { ok: true }; }
  if (route === 'pr') {
    const url = 'https://github.com/example/review/pull/42';
    s.pr = { number: 42, title: String(data.title), state: 'OPEN', url, checks: [{ name: 'Unit tests', bucket: 'pending', link: url, run_id: null }, { name: 'Lint', bucket: 'pass', link: url, run_id: null }] };
    return { url };
  }
  if (route === 'pr-comments') return [{ kind: 'inline', author: 'reviewer', body: 'Add a regression test for this change.', path: 'src/review.ts', line: 3, at: '', state: null, url: s.pr?.url ?? '' }] satisfies PrComment[];
  if (route === 'failed-log') return { log: 'Test failed: expected result to be defined' };
  return undefined;
}
