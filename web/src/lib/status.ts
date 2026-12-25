import { folderName } from './terminals';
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

/** The form names are compared in when searching: a folder name on macOS can be decomposed Hangul. */
export const searchable = (text?: string | null) => (text ?? '').toLowerCase().normalize('NFC');

export function matchesQuery(s: BoardSession, query: string): boolean {
  const q = searchable(query.trim());
  if (!q) return true;
  return [s.title, s.project, s.cwd, s.provider, s.model].some((v) =>
    searchable(v).includes(q),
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

/** Whether the work screen lists a session: not an archived one, nor one of a folder that is hidden or archived. */
export function isListed(s: BoardSession, settings: { sessionMeta?: Record<string, SessionMeta>; sidebarFolders?: Record<string, 'hidden' | 'archived' | null> }): boolean {
  return !settings.sessionMeta?.[sessionKey(s)]?.archived && !settings.sidebarFolders?.[projectKey(s.cwd, folderOf(s))];
}

export interface ProjectGroup {
  /** `pinned`, or `project:<folder>`. */
  key: string;
  /** Folder name; empty for the pinned group. */
  title: string;
  sessions: BoardSession[];
  runs: BoardSession[];
  /** Most urgent status in the group, for its header dot. */
  top: AgentStatus;
}

export function projectKey(cwd: string | null, label: string) {
  return cwd ? `project:${cwd}` : `unknown:${label}`;
}

export function isBackgroundAgentSession(s: BoardSession): boolean {
  return Boolean(s.non_interactive || s.orphan_subagent) && !s.managed && s.status !== 'needs';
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
  folders: Record<string, 'hidden' | 'archived' | null> = {},
  folderPins: Record<string, number | null> = {},
  hideAgentRuns = false,
) {
  const byFolder = new Map<string, ProjectGroup & { newest: number }>();
  const archived: BoardSession[] = [];
  const pinned: BoardSession[] = [];
  const stored = new Map<string, BoardSession[]>();
  const needle = searchable(query.trim());
  for (const s of sessions) {
    const m = meta[sessionKey(s)];
    const title = folderOf(s);
    const key = projectKey(s.cwd, title);
    const mode = folders[key];
    if (mode === 'hidden') continue;
    if (mode === 'archived') {
      const list = stored.get(key);
      if (list) list.push(s);
      else stored.set(key, [s]);
      continue;
    }
    if (m?.archived) {
      archived.push(s);
      continue;
    }
    if (needle && ![m?.title?.trim() || s.title, s.project, s.cwd, s.provider, s.model]
      .some(value => searchable(value).includes(needle))) continue;
    if (m?.pinned) {
      pinned.push(s);
      continue;
    }
    const isAgentRun = isBackgroundAgentSession(s);
    if (hideAgentRuns && isAgentRun) continue;
    let group = byFolder.get(key);
    if (!group) {
      group = { key, title, sessions: [], runs: [], top: s.status, newest: 0 };
      byFolder.set(key, group);
    }
    const bucket = isAgentRun ? group.runs : group.sessions;
    bucket.push(s);
    if (URGENCY.indexOf(s.status) < URGENCY.indexOf(group.top)) group.top = s.status;
    group.newest = Math.max(group.newest, Date.parse(s.updated_at) || 0);
  }
  for (const [key, pinnedAt] of Object.entries(folderPins)) {
    if (pinnedAt == null || folders[key] || byFolder.has(key)) continue;
    const path = key.slice(key.indexOf(':') + 1);
    if (needle && !searchable(path).includes(needle)) continue;
    byFolder.set(key, { key, title: folderName(path), sessions: [], runs: [], top: 'unknown', newest: 0 });
  }
  const urgent = (s: AgentStatus) => Number(s !== 'needs' && s !== 'failed');
  const order = (a: BoardSession, b: BoardSession) => URGENCY.indexOf(a.status) - URGENCY.indexOf(b.status) || byRecent(a, b);
  const groups: ProjectGroup[] = [...byFolder.values()].sort((a, b) => {
    const first = folderPins[a.key], second = folderPins[b.key];
    if (first != null && second != null) return first - second || a.key.localeCompare(b.key);
    if (first != null) return -1;
    if (second != null) return 1;
    return urgent(a.top) - urgent(b.top) || b.newest - a.newest || a.title.localeCompare(b.title);
  });
  for (const group of groups) {
    group.sessions.sort(order);
    group.runs.sort(order);
  }
  if (pinned.length) {
    const place = (s: BoardSession) => meta[sessionKey(s)]?.pinOrder ?? Number.POSITIVE_INFINITY;
    const top = pinned.reduce((a, s) => URGENCY.indexOf(a) < URGENCY.indexOf(s.status) ? a : s.status, pinned[0].status);
    groups.unshift({ key: 'pinned', title: '', sessions: pinned.sort((a, b) => place(a) - place(b) || order(a, b)), runs: [], top });
  }
  return { groups, archived, stored };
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
