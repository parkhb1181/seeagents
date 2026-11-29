import type {
  AgentStatus,
  BoardSession,
  BoardSnapshot,
  PaneRef,
  StatusCounts,
  SubagentSummary,
} from '../types';

export const STATUSES: AgentStatus[] = ['needs', 'running', 'failed', 'stopped', 'done'];

/** Most urgent first — drives the tray expression and the tray list order. */
export const URGENCY: AgentStatus[] = ['needs', 'failed', 'running', 'stopped', 'done'];

export type GroupId = 'needs' | 'running' | 'attention' | 'done';
export const GROUP_ORDER: GroupId[] = ['needs', 'running', 'attention', 'done'];

export interface SessionGroup {
  id: GroupId;
  sessions: BoardSession[];
}

export const sessionKey = (s: PaneRef) => `${s.provider}:${s.id}`;

export function groupOf(status: AgentStatus): GroupId {
  if (status === 'needs') return 'needs';
  if (status === 'running') return 'running';
  if (status === 'failed' || status === 'stopped') return 'attention';
  return 'done';
}

/** Flatten the server groups; a session that appears twice keeps its first entry. */
export function allSessions(board: BoardSnapshot | null | undefined): BoardSession[] {
  if (!board?.groups) return [];
  const seen = new Set<string>();
  const out: BoardSession[] = [];
  for (const status of STATUSES) {
    for (const s of board.groups[status] ?? []) {
      const key = sessionKey(s);
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(s);
    }
  }
  return out;
}

export function folderOf(s: Pick<BoardSession, 'project' | 'cwd' | 'provider'>): string {
  if (s.project?.trim()) return s.project.trim();
  const parts = (s.cwd ?? '').split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] ?? s.provider;
}

export function matchesQuery(s: BoardSession, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return [s.title, s.project, s.cwd, s.provider, s.model].some((v) =>
    (v ?? '').toLowerCase().includes(q),
  );
}

const byRecent = (a: BoardSession, b: BoardSession) =>
  (b.updated_at || '').localeCompare(a.updated_at || '') || a.id.localeCompare(b.id);

/**
 * Sidebar groups: Needs input / Running / Needs attention (failed + stopped) / Done.
 * Empty groups are dropped.
 */
export function groupSessions(sessions: BoardSession[], query = ''): SessionGroup[] {
  const buckets: Record<GroupId, BoardSession[]> = { needs: [], running: [], attention: [], done: [] };
  for (const s of sessions) {
    if (matchesQuery(s, query)) buckets[groupOf(s.status)].push(s);
  }
  // Within "attention", failures come before stalls; otherwise newest first.
  buckets.attention.sort((a, b) =>
    a.status === b.status ? byRecent(a, b) : a.status === 'failed' ? -1 : 1,
  );
  for (const id of ['needs', 'running', 'done'] as const) buckets[id].sort(byRecent);
  return GROUP_ORDER.map((id) => ({ id, sessions: buckets[id] })).filter((g) => g.sessions.length > 0);
}

export function countStatuses(items: { status: AgentStatus }[]): StatusCounts {
  const c: StatusCounts = { running: 0, needs: 0, failed: 0, stopped: 0, done: 0 };
  for (const it of items) c[it.status] += 1;
  return c;
}

export type Expression = 'idle' | 'running' | 'needs' | 'done' | 'failed';

/** Tray/logo expression = most urgent session. Stopped has no face of its own and reads as idle. */
export function expressionFor(sessions: { status: AgentStatus }[]): Expression {
  const c = countStatuses(sessions);
  if (c.needs) return 'needs';
  if (c.failed) return 'failed';
  if (c.running) return 'running';
  if (c.done && !c.stopped) return 'done';
  return 'idle';
}

export function byUrgency<T extends { status: AgentStatus }>(items: T[]): T[] {
  return items
    .map((it, i) => ({ it, i }))
    .sort((a, b) => URGENCY.indexOf(a.it.status) - URGENCY.indexOf(b.it.status) || a.i - b.i)
    .map((x) => x.it);
}

/** Next needs-input session after `currentKey`, wrapping around. */
export function nextNeeds(sessions: BoardSession[], currentKey: string | null): BoardSession | null {
  const needs = sessions.filter((s) => s.status === 'needs');
  if (needs.length === 0) return null;
  const at = needs.findIndex((s) => sessionKey(s) === currentKey);
  return needs[(at + 1) % needs.length];
}

/** Parents before their children, preserving server order among siblings. */
export function orderSubagents(subs: SubagentSummary[]): SubagentSummary[] {
  const ids = new Set(subs.map((s) => s.agent_id));
  const children = new Map<string, SubagentSummary[]>();
  const roots: SubagentSummary[] = [];
  for (const s of subs) {
    const parent = s.parent_agent_id;
    if (parent && parent !== s.agent_id && ids.has(parent)) {
      children.set(parent, [...(children.get(parent) ?? []), s]);
    } else {
      roots.push(s);
    }
  }
  const out: SubagentSummary[] = [];
  const seen = new Set<string>();
  const visit = (s: SubagentSummary) => {
    if (seen.has(s.agent_id)) return;
    seen.add(s.agent_id);
    out.push(s);
    for (const c of children.get(s.agent_id) ?? []) visit(c);
  };
  roots.forEach(visit);
  subs.forEach(visit);
  return out;
}
