import type {
  AgentStatus,
  BoardSession,
  BoardSnapshot,
  PaneRef,
  SessionMeta,
  StatusCounts,
  SubagentSummary,
} from '../types';

export const STATUSES: AgentStatus[] = ['needs', 'running', 'failed', 'stopped', 'unknown', 'done'];

/** Most urgent first — drives the tray expression and the tray list order. */
export const URGENCY: AgentStatus[] = ['needs', 'failed', 'running', 'stopped', 'unknown', 'done'];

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
  if (status === 'failed' || status === 'stopped' || status === 'unknown') return 'attention';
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
    Number(b.status === 'failed') - Number(a.status === 'failed') || byRecent(a, b),
  );
  for (const id of ['needs', 'running', 'done'] as const) buckets[id].sort(byRecent);
  return GROUP_ORDER.map((id) => ({ id, sessions: buckets[id] })).filter((g) => g.sessions.length > 0);
}

export function countStatuses(items: { status: AgentStatus }[]): StatusCounts {
  const c: StatusCounts = { running: 0, needs: 0, failed: 0, stopped: 0, done: 0 };
  for (const it of items) c[it.status] = (c[it.status] ?? 0) + 1;
  return c;
}

export type Expression = 'idle' | 'running' | 'needs' | 'done' | 'failed';

/** Tray/logo expression = most urgent session. Stopped has no face of its own and reads as idle. */
export function expressionFor(sessions: { status: AgentStatus }[]): Expression {
  const c = countStatuses(sessions);
  if (c.needs) return 'needs';
  if (c.failed) return 'failed';
  if (c.running) return 'running';
  if (c.done && !c.stopped && !c.unknown) return 'done';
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
      const siblings = children.get(parent) ?? [];
      siblings.push(s);
      children.set(parent, siblings);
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

export interface ProjectGroup {
  /** `pinned`, or `project:<folder>`. */
  key: string;
  /** Folder name; empty for the pinned group. */
  title: string;
  sessions: BoardSession[];
  /** Most urgent status in the group, for its header dot. */
  top: AgentStatus;
}

/**
 * Sidebar groups by project folder: pinned sessions first, then one group per folder.
 * Folders with something waiting on the user come first, then the most recently active.
 * Archived sessions are left out (`archived` counts them).
 */
export function groupByProject(
  sessions: BoardSession[],
  meta: Record<string, SessionMeta> = {},
  query = '',
): { groups: ProjectGroup[]; archived: BoardSession[] } {
  const pinned: BoardSession[] = [];
  const byFolder = new Map<string, BoardSession[]>();
  const archived: BoardSession[] = [];
  for (const s of sessions) {
    const m = meta[sessionKey(s)];
    if (m?.archived) {
      archived.push(s);
      continue;
    }
    const title = m?.title?.trim();
    if (!matchesQuery(title ? { ...s, title } : s, query)) continue;
    if (m?.pinned) {
      pinned.push(s);
      continue;
    }
    const folder = folderOf(s);
    const list = byFolder.get(folder) ?? [];
    list.push(s);
    byFolder.set(folder, list);
  }
  const rank = (list: BoardSession[]) => Math.min(...list.map((s) => URGENCY.indexOf(s.status)));
  const newest = (list: BoardSession[]) => Math.max(...list.map((s) => Date.parse(s.updated_at ?? '') || 0));
  const order = (list: BoardSession[]) =>
    list.sort((a, b) => URGENCY.indexOf(a.status) - URGENCY.indexOf(b.status) || byRecent(a, b));
  const groups: ProjectGroup[] = [...byFolder.entries()]
    .map(([title, list]) => ({ key: `project:${title}`, title, sessions: order(list), top: URGENCY[rank(list)], newest: newest(list) }))
    .sort((a, b) => {
      const wait = (g: ProjectGroup) => (g.top === 'needs' || g.top === 'failed' ? 0 : 1);
      return wait(a) - wait(b) || b.newest - a.newest || a.title.localeCompare(b.title);
    }).map(({ newest: _, ...group }) => group);
  if (pinned.length) {
    // Pinned sessions keep the order the user dragged them into.
    const place = (s: BoardSession) => meta[sessionKey(s)]?.pinOrder ?? Number.POSITIVE_INFINITY;
    const list = order(pinned).sort((a, b) => place(a) - place(b));
    groups.unshift({ key: 'pinned', title: '', sessions: list, top: URGENCY[rank(pinned)] });
  }
  return { groups, archived };
}

/**
 * A finished session the user has not looked at since it finished (blue dot):
 * marked unread by hand, or its last write is newer than the last look
 * (or than `baseline`, for sessions never opened in the app).
 */
export function isUnseen(
  s: Pick<BoardSession, 'status' | 'updated_at'>,
  m: SessionMeta | undefined,
  baseline: string | undefined,
): boolean {
  if (s.status !== 'done') return false;
  if (m?.unread) return true;
  const since = m?.seenAt ?? baseline;
  if (!since) return false;
  return Date.parse(s.updated_at) > Date.parse(since);
}

/** The service a model name belongs to; falls back to `fallback` (the parent session's). */
export function providerOfModel(model: string | null | undefined, fallback: string): string {
  const m = (model ?? '').toLowerCase();
  if (/claude|opus|sonnet|haiku|fable|mythos/.test(m)) return 'claude';
  if (/gpt|codex|^o\d/.test(m)) return 'codex';
  if (/gemini|antigravity/.test(m)) return 'antigravity';
  return fallback;
}

export interface SubagentTally {
  running: number;
  done: number;
  /** Waiting for an approval or an answer. */
  needs: number;
  failed: number;
}

/** Subagents by state, for the one-line summaries: stopped ones count as finished. */
export function tallySubagents(subs: Pick<SubagentSummary, 'status'>[]): SubagentTally {
  const out: SubagentTally = { running: 0, done: 0, needs: 0, failed: 0 };
  for (const s of subs) {
    if (s.status === 'running') out.running += 1;
    else if (s.status === 'needs') out.needs += 1;
    else if (s.status === 'failed') out.failed += 1;
    else if (s.status !== 'unknown') out.done += 1;
  }
  return out;
}
