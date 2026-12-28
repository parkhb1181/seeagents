import { requestDeadline } from './lib/requestDeadline';
import type { ConversationLink } from './lib/conversations';
import type { PaneRef } from './types';
import type { Pending } from './lib/live';
import type { CheckpointListing, CheckpointPreview, RewindInput, RewindResult } from './lib/checkpoints';
import type { PermCatalog, PermPicks, PermState } from './lib/perm';
import type {
  AppUpdate,
  PullRequestSummary,
  ChatEvent,
  UsageRow,
  GitStatus,
  ReviewResp,
  ReviewArea,
  GitAction,
  PrComment, PushTarget,
  Listening,
  NoticesPage,
  ArtifactPage,
  Extension,
  Schedule,
  ScheduleInput,
  SearchPage,
  BankedResetCredit,
  BillingInfo,
  BoardProvider,
  BoardSnapshot,
  DashboardResponse,
  DeepPartial,
  FocusResp,
  HistoryPage,
  ModelsResp,
  ShellResp,
  AccountProfile,
  SessionLogin,
  HandoffResp,
  SlashCommand,
  Meta,
  NewsSnapshot,
  OAuthSessionView,
  ClaudeLoginStart,
  ClaudeLoginState,
  PairingOffer,
  ProviderKind,
  PreviewOverview,
  PreviewTicket,
  RemoteStatus,
  Approval,
  SendSessionPromptResp,
  SessionDetail,
  SessionEvents,
  Settings,
  SubagentDetail,
  UpdateStatus,
  WorktreeCreated,
  WorktreeListing,
  WorktreeSetupJob,
} from './types';
import type { Lang } from './lib/format';
import { phoneMode, phoneRequest } from './lib/phone';
import { fetchLocalApi } from './lib/auth';
import { forgetNewestPages, observeNewestPage, isLiveSnapshot, sseFrames, type LiveSnapshot } from './lib/live';
import { Lru } from './lib/share';
import { earlierCursor } from './lib/blocks';

/** `VITE_MOCK=1` at build/dev time, or `?mock=1` in the URL, serves fixtures instead of the backend. */
export const MOCK: boolean =
  import.meta.env.VITE_MOCK === '1' ||
  (typeof location !== 'undefined' && new URLSearchParams(location.search).get('mock') === '1');

export class ApiError extends Error {
  /** Refused or lost on the way: the desktop did not answer this request. */
  undelivered = false;
  constructor(
    public status: number,
    message: string,
    public field?: string,
    public details?: unknown,
  ) {
    super(message);
    this.name = 'ApiError';
  }
}

/** A phone in local session mode asked about a session not shared with `/phone`. */
export const isNotShared = (e: unknown): boolean =>
  e instanceof ApiError && e.status === 403 && e.message === 'session_not_shared';

function responseError(status: number, body: unknown): ApiError {
  const err = body as { error?: unknown; field?: unknown; message?: unknown } | null | undefined;
  const showDetail = typeof err?.error === 'string' &&
    ['cli_unavailable', 'gpt_account', 'goal_failed', 'trash_failed', 'session_still_running'].includes(err.error);
  const detail = showDetail && typeof err?.message === 'string' && err.message;
  return new ApiError(status, detail || (typeof err?.error === 'string' ? err.error : `HTTP ${status}`),
    typeof err?.field === 'string' ? err.field : undefined, body);
}

export const PAGE_SIZE = 400;

/** Last answer per polled path: an unchanged one (304, or the same bytes) comes back as the same object. */
interface Remembered {
  etag: string | null;
  text: string;
  value: unknown;
}
let cacheGeneration = 0;
const remembered = new Lru<string, Remembered>(32);

/** Drop every remembered answer, so the next read neither revalidates nor reuses one. */
export function forgetRemembered(): void {
  cacheGeneration++;
  remembered.clear();
  forgetNewestPages();
}

/** The parsed body of `text`, or the remembered object when the bytes did not change. */
function reuse(path: string, text: string, etag: string | null, parse: () => unknown): unknown {
  const last = remembered.get(path);
  if (last && last.text === text) {
    if (etag) last.etag = etag;
    return last.value;
  }
  const value = parse();
  remembered.set(path, { etag, text, value });
  return value;
}

async function request<T>(path: string, init: { method?: string; body?: unknown; remember?: boolean; signal?: AbortSignal; keepalive?: boolean } = {}): Promise<T> {
  const method = init.method ?? 'GET';
  const generation = cacheGeneration;
  const remember = init.remember === true && method === 'GET';
  if (MOCK) {
    const { mockRequest } = await import('./mock/server');
    const value = await mockRequest(method, path, init.body);
    return (remember && generation === cacheGeneration ? reuse(path, JSON.stringify(value), null, () => value) : value) as T;
  }
  if (phoneMode()) {
    // On a paired phone: sealed and sent to the desktop (LAN or relay).
    try {
      const { status, body } = await phoneRequest(method, path, init.body, init.signal);
      if (status >= 400) throw responseError(status, body);
      return (remember && generation === cacheGeneration ? reuse(path, JSON.stringify(body), null, () => body) : body) as T;
    } catch (e) {
      if (e instanceof ApiError) throw e;
      const err = e as { status?: number; message?: string };
      const lost = new ApiError(err.status ?? 0, err.message ?? 'network error');
      lost.undelivered = true;
      throw lost;
    }
  }
  const headers: Record<string, string> = { Accept: 'application/json' };
  const binary = init.body instanceof Blob ? init.body : undefined;
  if (init.body !== undefined) headers['Content-Type'] = binary ? 'application/octet-stream' : 'application/json';
  // Every state-changing request carries this header; the backend rejects cross-site posts without it.
  if (method !== 'GET') headers['X-SeeAgents'] = '1';
  // This user's API token: other accounts on the computer can reach loopback too.
  // Ask whether the remembered answer is still current; the server answers 304 if so.
  const last = remember ? remembered.get(path) : undefined;
  if (last?.etag) headers['If-None-Match'] = last.etag;
  const json = binary || init.body === undefined ? undefined : JSON.stringify(init.body);
  // A server rejecting the length can close the socket while fetch is still uploading.
  // Check the encoded body so the composer can reliably keep an oversized draft.
  const chatLimit = 8 * 1024 * 1024;
  if (json && json.length > chatLimit / 3 && ['/api/sessions/send', '/api/sessions/new', '/api/temporary-chat'].includes(path)
      && new Blob([json]).size > chatLimit) {
    const large = new ApiError(413, 'message_too_large');
    large.undelivered = true;
    throw large;
  }
  let res: Response;
  try {
    res = await fetchLocalApi(path, {
      method,
      headers,
      signal: init.signal,
      keepalive: init.keepalive,
      body: binary ?? json,
      // Remembered answers are revalidated by hand, never served from the HTTP cache.
      ...(remember ? { cache: 'no-store' as RequestCache } : {}),
    });
  } catch (e) {
    throw new ApiError(0, e instanceof Error ? e.message : 'network error');
  }
  if (res.status === 304 && last) return last.value as T;
  // Cut off on the way: nobody knows what came of the request.
  const text = await res.text().catch((e: unknown) => { if (init.signal?.aborted) throw e; throw new ApiError(0, e instanceof Error ? e.message : 'network error'); });
  const parse = () => {
    try {
      return text ? (JSON.parse(text) as unknown) : undefined;
    } catch {
      return undefined;
    }
  };
  if (!res.ok) throw responseError(res.status, parse());
  return (remember && generation === cacheGeneration ? reuse(path, text, res.headers.get('ETag'), parse) : parse()) as T;
}

const enc = encodeURIComponent;

/**
 * Follow `GET /api/sessions/{provider}/{id}/live` (Server-Sent Events) until `signal`
 * aborts or the stream ends. Read with fetch, not EventSource, so it can carry the
 * token header. Resolves when the stream closes; rejects on HTTP or network errors.
 */
async function followLive(provider: BoardProvider, id: string, onSnap: (s: LiveSnapshot, eventId?: string) => void, signal: AbortSignal, lastEventId?: string, snapshotOnly = false): Promise<void> {
  if (MOCK) {
    const { mockLive } = await import('./mock/server');
    return mockLive(provider, id, onSnap, signal, snapshotOnly);
  }
  if (snapshotOnly) {
    const snap = await api.liveSnapshot(provider, id, signal);
    if (!signal.aborted) onSnap(snap, `${snap.generation}:${snap.version}`);
    return;
  }
  const headers: Record<string, string> = { Accept: 'text/event-stream' };
  if (lastEventId) headers['Last-Event-ID'] = lastEventId;
  // Includes opening the response. Server comments arrive at least every 15s.
  const deadline = requestDeadline(signal, 40_000);
  try {
    const res = await fetchLocalApi(`/api/sessions/${enc(provider)}/${enc(id)}/live`, { headers, signal: deadline.signal, cache: 'no-store' });
    if (!res.ok || !res.body) throw new ApiError(res.status, `HTTP ${res.status}`);
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buf = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      deadline.renew();
      const frames = sseFrames(buf + decoder.decode(value, { stream: true }));
      buf = frames.rest;
      for (const [i, data] of frames.data.entries()) {
        let snap: unknown;
        try { snap = JSON.parse(data); } catch { continue; }
        if (isLiveSnapshot(snap)) {
          onSnap(snap, frames.ids[i]);
        }
      }
    }
  } finally {
    deadline.close();
  }
}
const post = <T>(path: string, body?: unknown) => request<T>(path, { method: 'POST', body });

/** Work that can take minutes. A WebView gives up on a silent request after one, so the
 * server answers `{pending}` before that and is asked again until the work has ended. */
async function postLong<T>(path: string, body: unknown): Promise<T> {
  let answer = await post<T | { pending: string }>(path, body);
  let lost = 0;
  while (answer && typeof answer === 'object' && 'pending' in answer) {
    const waiting: { pending: string } = answer;
    try {
      answer = await request<T | { pending: string }>(`/api/worktrees/pending/${enc(waiting.pending)}`);
      lost = 0;
    } catch (e) {
      // Asking again is safe: it does not start the work a second time.
      if (!(e instanceof ApiError) || e.status !== 0 || ++lost > 5) throw e;
      await new Promise(r => setTimeout(r, 2000));
    }
  }
  return answer as T;
}

/** Set once the paged events route is known to be missing (older backend). */
let eventsRouteMissing = false;
let phoneBoardMissing = false;

export interface DiscoverResult {
  added: number;
  updated: number;
  /** Found but not saved. */
  unsaved: number;
  /** Logins of accounts the list has in another way. */
  known: number;
  /** Found but not readable, by provider and reason. */
  skipped: { provider: ProviderKind; reason: 'expired' | 'sign_in_again' | 'credential_store' | 'unreachable' | 'other'; count: number }[];
  dashboard: DashboardResponse;
}

export interface AccountSelection {
  verified_email?: string | null;
  active: string | null;
  eligible: string[];
  customized: boolean;
}

export interface TemporaryMessage { role: 'user' | 'assistant'; text: string }

export const api = {
  temporaryChat: (provider: 'codex' | 'claude', messages: TemporaryMessage[], signal: AbortSignal) =>
    request<{ text: string }>('/api/temporary-chat', { method: 'POST', body: { provider, messages }, signal }),
  accountSelections: () => request<Record<ProviderKind, AccountSelection>>('/api/accounts/selections'),
  useAccount: (id: string) => post<AccountSelection>('/api/accounts/' + enc(id) + '/use'),
  resetAccount: (provider: ProviderKind) => post('/api/accounts/' + provider + '/use-default'),
  getResponsiveness: () => request<unknown[]>('/api/diagnostics/responsiveness', { signal: AbortSignal.timeout(2000) }),
  // ── workspace ──
  async exportSession(provider: string, id: string) {
    const res = await fetchLocalApi(`/api/sessions/${enc(provider)}/${enc(id)}/export`, { cache: 'no-store' });
    if (!res.ok) throw responseError(res.status, await res.json().catch(() => null));
    const filename = /filename="([a-zA-Z0-9_-]+\.md)"/.exec(res.headers.get('Content-Disposition') ?? '')?.[1];
    return { blob: await res.blob(), filename: filename ?? 'seeagents.md' };
  },
  openSessionFolder: (provider: string, id: string) =>
    post<{ ok: boolean }>(`/api/sessions/${enc(provider)}/${enc(id)}/open-folder`),
  getBoard: (signal?: AbortSignal) => request<BoardSnapshot>('/api/board', { signal }),
  /** One encrypted round-trip on current desktops, independently useful on older ones. */
  async getPhoneBoard(signal?: AbortSignal): Promise<{ board: BoardSnapshot | null; error: ApiError | null; approvals: Approval[] | null }> {
    if (!phoneBoardMissing) {
      try {
        const bundle = await request<{ board: unknown; board_status: number; approvals: Approval[] | null }>('/api/phone/board', { signal });
        if (bundle && typeof bundle.board_status === 'number') {
          return { board: bundle.board_status === 200 ? bundle.board as BoardSnapshot : null,
            error: bundle.board_status === 200 ? null : responseError(bundle.board_status, bundle.board), approvals: bundle.approvals };
        }
        phoneBoardMissing = true;
      } catch (e) {
        if (!(e instanceof ApiError) || ![403, 404, 405].includes(e.status)) throw e;
        phoneBoardMissing = true;
      }
    }
    const [result, approvals] = await Promise.all([
      api.getBoard(signal).then(board => ({ board, error: null }), error => ({ board: null, error })),
      request<Approval[]>('/api/approvals', { signal }).catch(() => null),
    ]);
    return { ...result, approvals };
  },
  /** Past sessions of any age, newest first, matching every word of `q`. */
  getHistory: (q: string, limit = 60, past = false, folder?: string, exclude?: string[], hideAgentRuns = false) =>
    exclude?.length ? post<HistoryPage>('/api/history', { q, limit, past, folder, exclude, hide_agent_runs: hideAgentRuns }) :
      request<HistoryPage>(`/api/history?q=${enc(q)}&limit=${limit}${past ? '&past=true' : ''}${hideAgentRuns ? '&hide_agent_runs=true' : ''}${folder ? '&folder=' + enc(folder) : ''}`),
  // ── library: search, artifacts, skills and plugins, schedules ──
  search: (q: string, limit = 40, refresh = true) => request<SearchPage>(`/api/search?q=${enc(q)}&limit=${limit}&refresh=${refresh}`),
  getArtifacts: (days = 14, q = '') => request<ArtifactPage>(`/api/artifacts?days=${days}&page=true&q=${enc(q)}`),
  getExtensions: () => request<Extension[]>('/api/extensions'),
  nativeTerminal: (provider: string, id: string) =>
    post<{ ticket: string; term: string }>(`/api/sessions/${enc(provider)}/${enc(id)}/native-terminal`),
  codexGoal: (id: string, command: { action: 'get' | 'pause' | 'resume' | 'clear' } | { action: 'set'; objective: string }) =>
    post<{ goal?: { objective?: string; status?: string } | null }>(`/api/sessions/codex/${enc(id)}/goal`, command),
  terminalTicket: (provider: string, id: string) =>
    post<{ ticket: string; term?: string }>(`/api/sessions/${enc(provider)}/${enc(id)}/terminal`),
  /** A terminal tab of its own in `cwd` (the same `id` attaches to the same shell again). */
  folderTerminalTicket: (id: string, cwd: string) => post<{ ticket: string; term: string }>('/api/terminal/ticket', { id, cwd }),
  /** End a terminal: its shell stops. */
  closeTerminal: (id: string) => request<{ closed: boolean }>(`/api/terminal/${enc(id)}`, { method: 'DELETE' }),
  /** `local`: only what the folder says, without asking GitHub. */
  getGit: (provider: string, id: string, local = false) => request<GitStatus>(`/api/sessions/${enc(provider)}/${enc(id)}/git${local ? '?local=true' : ''}`),
  failedLog: (provider: string, id: string, run: string) =>
    request<{ log: string }>(`/api/sessions/${enc(provider)}/${enc(id)}/git/failed-log?run=${enc(run)}`),
  gitCommit: (provider: string, id: string, message: string, stagedOnly: boolean, { branch, commit }: ReviewResp) =>
    post<{ commit: string }>(`/api/sessions/${enc(provider)}/${enc(id)}/git/commit`, { message, staged_only: stagedOnly, branch, commit }),
  /** `seen`: their part of the diff on screen; refused when it is no longer the same. */
  gitFiles: (provider: string, id: string, action: GitAction, paths: string[], seen?: { area?: ReviewArea; shown?: string; stamps?: Record<string, string> }) =>
    post<{ backups: string[] }>(`/api/sessions/${enc(provider)}/${enc(id)}/git/files`, { action, paths, ...seen }),
  gitHunk: (provider: string, id: string, action: GitAction, path: string, hunk: string) =>
    post<{ backups: string[] }>(`/api/sessions/${enc(provider)}/${enc(id)}/git/hunk`, { action, path, hunk }),
  prComments: (provider: string, id: string) => request<PrComment[]>(`/api/sessions/${enc(provider)}/${enc(id)}/git/pr-comments`),
  /** What a push would send and where; `gitPush` sends only that. */
  gitPushTarget: (provider: string, id: string) => request<PushTarget>(`/api/sessions/${enc(provider)}/${enc(id)}/git/push`),
  gitPush: (provider: string, id: string, confirmed: PushTarget) =>
    post<{ ok: boolean }>(`/api/sessions/${enc(provider)}/${enc(id)}/git/push`, confirmed),
  gitPr: (provider: string, id: string, title: string, body: string, { branch, commit }: PushTarget) =>
    post<{ url: string }>(`/api/sessions/${enc(provider)}/${enc(id)}/git/pr`, { title, body, branch, commit }),
  getReview: (provider: string, id: string, area: ReviewArea = 'all') =>
    request<ReviewResp>(`/api/sessions/${enc(provider)}/${enc(id)}/diff${area === 'all' ? '' : `?area=${area}`}`),
  getUsage: (days: number, signal?: AbortSignal) => request<{
    rows: UsageRow[];
    skipped: { oversized: number; unparsable: number; unreadable_files: number };
  }>(`/api/usage?days=${days}&details=true`, { signal }),
  getPorts: (signal = AbortSignal.timeout(30_000)) => request<Listening[]>('/api/ports', { signal }),
  sessionImage: (provider: string, id: string, path: string, signal?: AbortSignal) =>
    request<{ data: string }>(`/api/sessions/${enc(provider)}/${enc(id)}/image?path=${enc(path)}`, { signal }),
  attachmentPreview: (name: string, signal?: AbortSignal) => request<{ data: string }>(`/api/attachments/${enc(name)}/preview`, { signal }),
  attachFile: (file: File) => request<{ path: string }>(`/api/attachments/file?name=${enc(file.name)}`, { method: 'POST', body: file }),
  attachImage: (data: string) => post<{ path: string }>('/api/attachments', { data }),
  getNotices: (since: number, signal?: AbortSignal) => request<NoticesPage>(`/api/notices?since=${since}`, { signal }),
  pullRequests: (urls: string[]) => post<{ pull_requests: PullRequestSummary[] }>('/api/pull-requests', { urls }),
  openUrl: (url: string) => post<{ ok: boolean }>('/api/open-url', { url }),
  openFile: (path: string, reveal = false) => post<{ ok: boolean }>('/api/files/open', { path, reveal }),
  getSchedules: () => request<Schedule[]>('/api/schedules'),
  /** Why some of the saved schedules are missing from the list. */
  lostSchedules: () => request<{ lost: string | null }>('/api/schedules/lost'),
  createSchedule: (input: ScheduleInput) => post<Schedule>('/api/schedules', input),
  updateSchedule: (id: string, input: ScheduleInput) =>
    request<Schedule>(`/api/schedules/${enc(id)}`, { method: 'PUT', body: input }),
  deleteSchedule: (id: string) => request<{ ok: boolean }>(`/api/schedules/${enc(id)}`, { method: 'DELETE' }),
  setScheduleEnabled: (id: string, enabled: boolean) => post<Schedule>(`/api/schedules/${enc(id)}/enabled`, { enabled }),
  runSchedule: (id: string) => post<Schedule>(`/api/schedules/${enc(id)}/run`),
  getSubagent: (provider: BoardProvider, id: string, agentId: string, signal?: AbortSignal) =>
    request<SubagentDetail>(`/api/sessions/${enc(provider)}/${enc(id)}/subagents/${enc(agentId)}`, { signal }),
  /**
   * Newest page of events, or the page before `before` (a ChatEvent offset).
   * Falls back to the legacy message-only detail route when the paged route does not exist.
   */
  async getSessionEvents(provider: BoardProvider, id: string, before?: number, signal?: AbortSignal, verify = false): Promise<SessionEvents> {
    const generation = cacheGeneration;
    const base = `/api/sessions/${enc(provider)}/${enc(id)}`;
    let missing: ApiError | null = null;
    if (!eventsRouteMissing || phoneMode()) {
      try {
        const q = before !== undefined ? `&before=${before}` : verify ? '&verify=true' : '';
        const page = await request<SessionEvents>(`${base}/events?limit=${PAGE_SIZE}${q}`, { remember: before === undefined, signal });
        // A failed/oversized transport response must not look like the end of history.
        if (!page || !Array.isArray(page.events) || typeof page.has_older !== 'boolean') {
          throw new ApiError(502, 'invalid_events_page');
        }
        const cursor = earlierCursor(page);
        if (page.has_older && (cursor === undefined || !Number.isSafeInteger(cursor) || cursor < 0)) {
          throw new ApiError(502, 'invalid_events_page');
        }
        if (generation !== cacheGeneration) throw new DOMException('Settings changed', 'AbortError');
        if (before === undefined && !signal?.aborted) observeNewestPage(`${provider}:${id}`, page.events, page.has_older);
        return page;
      } catch (e) {
        // Phones are allowed to read the events route, but not legacy detail.
        if (phoneMode() || !(e instanceof ApiError) || (e.status !== 404 && e.status !== 405) || e.message === 'session_not_found' || e.message === 'session_unreachable') throw e;
        missing = e;
      }
    }
    if (before !== undefined) throw missing ?? new ApiError(404, 'events_route_missing');
    const detail = await request<SessionDetail>(base, { signal });
    // The session exists but the paged route answered 404: the route itself is missing.
    if (missing?.status === 405 || missing?.message === 'not_found') eventsRouteMissing = true;
    const page = {
      events: detail.messages.map((m, i) => ({
        offset: i,
        index: 0,
        kind: m.role,
        text: m.text,
        file: '',
        failed: false,
        timestamp: m.timestamp ?? '',
      })),
      has_older: false,
      active_run: detail.active_run,
      partial: true,
    };
    if (generation !== cacheGeneration) throw new DOMException('Settings changed', 'AbortError');
    if (!signal?.aborted) observeNewestPage(`${provider}:${id}`, page.events, page.has_older);
    return page;
  },
  async readReply(provider: BoardProvider, id: string, event: ChatEvent, signal: AbortSignal): Promise<string> {
    const base = `/api/sessions/${enc(provider)}/${enc(id)}/events?offset=${event.offset}&index=${event.index}&hash=${enc(event.body_hash!)}`;
    const parts: string[] = [];
    let start = 0;
    for (;;) {
      const deadline = requestDeadline(signal, 30_000);
      const part = await request<{ text: string; next: number | null }>(`${base}&start=${start}`, { signal: deadline.signal }).finally(deadline.close);
      if (typeof part.text !== 'string') throw new Error('Invalid message body');
      parts.push(part.text);
      if (part.next === null) return parts.join('');
      if (!Number.isSafeInteger(part.next) || part.next <= start) throw new Error('Invalid message cursor');
      start = part.next;
    }
  },
  /** Desktop app: open one session in a window of its own. `ok: false` in a browser. */
  openWindow: (provider: BoardProvider, id: string, x?: number, y?: number) =>
    post<{ ok: boolean }>('/api/app/window', { session: `${provider}:${id}`, x, y }),
  getModels: () => request<ModelsResp>('/api/models'),
  getPermissionModes: () => request<PermCatalog>('/api/permission-modes'),
  getPermission: (provider: BoardProvider, id: string) =>
    request<PermState>(`/api/sessions/${enc(provider)}/${enc(id)}/permission-mode`),
  setPermission: (provider: BoardProvider, id: string, picks: PermPicks) =>
    post<PermState>(`/api/sessions/${enc(provider)}/${enc(id)}/permission-mode`, { picks }),
  getCommands: (provider: BoardProvider, cwd: string | null | undefined, sessionId?: string) =>
    request<SlashCommand[]>(`/api/commands?provider=${enc(provider)}&cwd=${enc(cwd ?? '')}${sessionId ? `&session_id=${enc(sessionId)}` : ''}`),
  runShell: (cwd: string | null | undefined, command: string) =>
    post<ShellResp>('/api/sessions/shell', { cwd, command }),
  recoveryRows: (provider: BoardProvider, id: string, signal?: AbortSignal) =>
    request<Pending[]>(`/api/chat-recovery/session/${enc(provider)}/${enc(id)}`, { signal }),
  acknowledgeReceipt: (id: string) => phoneMode() ? Promise.resolve() :
    request<void>(`/api/chat-recovery/receipt/${enc(id)}`, { method: 'DELETE' }),
  sendPrompt: (payload: {
    receipt?: { id: string; text?: string; at: number; cursor?: Pending['cursor'] };
    provider: BoardProvider;
    session_id: string;
    cwd?: string | null;
    prompt: string;
    model?: string;
    effort?: string;
    /** Empty: standard speed. Left out: as the session runs. */
    fast?: string;
    /** Claude: into the running turn, also when it runs with other settings. */
    join?: boolean;
    /** Claude: now, though it needs a new process and so ends the session's background tasks. */
    end_tasks?: boolean;
    /** `live`: into the program that has the session open. Default: resume here. */
    route?: 'live';
    /** Claude: continue as a new branch of the conversation. */
    fork?: boolean;
  }) =>
    request<SendSessionPromptResp>('/api/sessions/send', {
      method: 'POST',
      signal: AbortSignal.timeout(90_000),
      body: { ...payload, receipt: payload.receipt?.text === payload.prompt
        ? { ...payload.receipt, text: undefined } : payload.receipt, resume_id: payload.session_id, auto_send: true },
    }),
  followLive,
  acknowledgeReply: (provider: BoardProvider, id: string, generation: string, version: number) =>
    post<void>(`/api/sessions/${enc(provider)}/${enc(id)}/live/ack`, { generation, version }),
  async liveSnapshot(provider: BoardProvider, id: string, signal: AbortSignal) {
    const deadline = requestDeadline(signal, 5000);
    try {
      const snap = await request<unknown>(`/api/sessions/${enc(provider)}/${enc(id)}/live?snapshot=true`, { signal: deadline.signal });
      if (!isLiveSnapshot(snap)) throw new Error('Invalid live snapshot');
      return snap;
    } finally {
      deadline.close();
    }
  },
  /** Move a session's transcript to the OS Trash (restorable there). checkpoints_left: some may still be in a repository. */
  trashSession: (provider: BoardProvider, id: string) =>
    post<{ ok: boolean; moved: number; checkpoints_left?: boolean }>('/api/sessions/trash', { provider, id }),
  /** The system folder picker (macOS); `path` null when cancelled. */
  pickFolder: () => post<{ path: string | null }>('/api/pick-folder', {}),
  /** Summarise (compact) a session this app runs, now. */
  compactSession: (provider: BoardProvider, id: string) =>
    post<{ ok: boolean }>(`/api/sessions/${enc(provider)}/${enc(id)}/compact`, {}),
  getCheckpoints: (provider: BoardProvider, id: string, cwd?: string | null) =>
    request<CheckpointListing>(`/api/sessions/${enc(provider)}/${enc(id)}/checkpoints?cwd=${enc(cwd ?? '')}`),
  previewCheckpoint: (provider: BoardProvider, id: string, n: number, cwd?: string | null) =>
    post<CheckpointPreview>(`/api/sessions/${enc(provider)}/${enc(id)}/checkpoints/preview`, { n, cwd }),
  rewindSession: (provider: BoardProvider, id: string, input: RewindInput) =>
    post<RewindResult>(`/api/sessions/${enc(provider)}/${enc(id)}/rewind`, input),
  stopRun: (provider: BoardProvider, sessionId: string) =>
    post<{ ok: boolean; stopped: boolean }>('/api/sessions/stop', { provider, session_id: sessionId }),
  newSession: (payload: { provider: BoardProvider; cwd?: string | null; prompt: string; model?: string; effort?: string; fast?: string; worktree?: string; worktree_base?: string; permission: PermPicks; account?: string; receipt?: string }) =>
    post<{ ok: boolean; provider: ProviderKind; cwd: string; hint: string | null; session_id?: string }>(
      '/api/sessions/new',
      payload,
    ),
  /** Continue a session stopped at a limit on another account (next ready one when `account` is absent). */
  conversationLinks: (signal?: AbortSignal) => request<ConversationLink[]>('/api/conversations', { signal, remember: true }),
  switchConversation: (source: PaneRef, target: BoardProvider) => post<ConversationLink>('/api/conversations/switch', { source, target }),
  handoffSession: (payload: { provider: BoardProvider; session_id: string; account?: string }) =>
    post<HandoffResp>('/api/sessions/handoff', payload),
  sessionLogin: (provider: BoardProvider, id: string) =>
    request<SessionLogin>(`/api/sessions/${enc(provider)}/${enc(id)}/login`),
  getProfiles: () => request<AccountProfile[]>('/api/profiles'),
  createProfile: (accountId: string) => post<AccountProfile>(`/api/profiles/${enc(accountId)}`, {}),
  focusWindow: (provider: BoardProvider, id: string) =>
    post<FocusResp>('/api/sessions/focus', { provider, id }),

  // ── worktrees (src/worktree_manage.rs) ──
  getWorktrees: (cwd: string, base?: string) =>
    request<WorktreeListing>(`/api/worktrees?cwd=${enc(cwd)}${base ? `&base=${enc(base)}` : ''}`),
  /** `auto`: the name was made up here, so a taken one gets a number behind it. */
  createWorktree: (cwd: string, name: string, base?: string, auto?: boolean) =>
    postLong<WorktreeCreated>('/api/worktrees', { cwd, name, ...(base ? { base } : {}), ...(auto ? { auto } : {}) }),
  /** 409 `worktree_unsafe` (with `changed`, `unpushed`, `ignored`, `submodules`) unless `force`. */
  removeWorktree: (cwd: string, path: string, force: boolean, deleteBranch: boolean) =>
    postLong<{ ok: boolean; branch_deleted: boolean; branch_note: string | null }>('/api/worktrees/remove', {
      cwd,
      path,
      force,
      delete_branch: deleteBranch,
    }),
  pruneWorktrees: (cwd: string) => post<{ ok: boolean; pruned: string[] }>('/api/worktrees/prune', { cwd }),
  /** 409 `setup_not_approved` until `approve` once for these commands. */
  runWorktreeSetup: (cwd: string, path: string, approve: boolean, commands: string[]) =>
    post<WorktreeSetupJob>('/api/worktrees/setup', { cwd, path, approve, commands }),
  getWorktreeSetup: (id: string) => request<WorktreeSetupJob>(`/api/worktrees/setup/${enc(id)}`),

  // ── settings / meta ──
  getSettings: (signal?: AbortSignal) => request<DeepPartial<Settings>>('/api/settings', { signal }),
  patchSettings: (patch: DeepPartial<Settings> | { phoneSessions: Record<string, boolean> }, keepalive = false) =>
    request<Settings & { notApplied?: string[] }>('/api/settings', { method: 'PATCH', body: patch, keepalive }),
  getMeta: (signal?: AbortSignal) => request<Meta>('/api/meta', { signal }),

  // ── accounts ──
  getDashboard: (lang: Lang, signal?: AbortSignal) => request<DashboardResponse>(`/api/dashboard?lang=${enc(lang)}`, { signal }),
  refreshAll: (lang: Lang) => post<DashboardResponse>(`/api/refresh?lang=${enc(lang)}`),
  refreshOne: (id: string, lang: Lang) =>
    post<DashboardResponse>(`/api/accounts/${enc(id)}/refresh?lang=${enc(lang)}`),
  discoverLocal: (lang: Lang, includeKeychain: boolean) =>
    post<DiscoverResult>(
      `/api/discover?lang=${enc(lang)}`,
      { include_keychain: includeKeychain, lang },
    ),
  createManualAccount: (payload: {
    provider: ProviderKind;
    label: string;
    plan?: string;
    billing: BillingInfo;
    manual_banked_resets: BankedResetCredit[];
  }) => post<{ id: string }>('/api/accounts', payload),
  patchAccount: (id: string, payload: { label?: string; plan?: string; enabled?: boolean }) =>
    request<void>(`/api/accounts/${enc(id)}`, { method: 'PATCH', body: payload }),
  deleteAccount: (id: string) => request<void>(`/api/accounts/${enc(id)}`, { method: 'DELETE' }),
  refreshNews: () => post<NewsSnapshot>('/api/news/refresh'),
  startOAuth: (provider: ProviderKind, label?: string) =>
    post<OAuthSessionView>('/api/oauth/start', { provider, label: label?.trim() || null }),
  pollOAuth: (id: string) => request<OAuthSessionView>(`/api/oauth/sessions/${enc(id)}`),
  submitOAuthCode: (id: string, code: string) =>
    post<{ account_id: string; label: string }>(`/api/oauth/sessions/${enc(id)}/code`, { code }),
  openOAuthInBrowser: (id: string) =>
    post<{ ok: boolean }>(`/api/oauth/sessions/${enc(id)}/open`, { browser: 'default' }),
  // Claude accounts sign in with Claude Code's own `claude auth login`.
  startClaudeLogin: () => post<ClaudeLoginStart>('/api/claude-login'),
  pollClaudeLogin: (id: string) => request<ClaudeLoginState>(`/api/claude-login/${enc(id)}`),
  cancelClaudeLogin: (id: string) => request<void>(`/api/claude-login/${enc(id)}`, { method: 'DELETE' }),

  // ── phone access (src/remote.rs, docs/MOBILE.md) ──
  getRemote: () => request<RemoteStatus>('/api/remote'),
  pairPhone: () => post<PairingOffer>('/api/remote/pair'),
  disableRemote: () => post<RemoteStatus>('/api/remote/disable'),
  removePhone: (id: string) => request<RemoteStatus>(`/api/remote/devices/${enc(id)}`, { method: 'DELETE' }),
  setRelay: (url: string | null) => request<RemoteStatus>('/api/remote/relay', { method: 'PUT', body: { url } }),
  setDirect: (on: boolean) => request<RemoteStatus>('/api/remote/direct', { method: 'PUT', body: { on } }),
  openTailscale: () => post<{ ok: boolean }>('/api/remote/direct/open-tailscale'),
  setLanHttp: (allow: boolean) => request<RemoteStatus>('/api/remote/lan', { method: 'PUT', body: { allow } }),
  /** Dev servers opened to paired phones (src/previews.rs). */
  getPreviews: (signal?: AbortSignal) => request<PreviewOverview>('/api/previews', { signal }),
  allowPreview: (port: number, hours: number) => post<PreviewOverview>('/api/previews', { port, hours }),
  endPreview: (port: number) => request<PreviewOverview>(`/api/previews/${port}`, { method: 'DELETE' }),
  /** On a phone only. */
  previewTicket: (port: number) => post<PreviewTicket>('/api/phone/previews/ticket', { port }),
  // ── permission requests answered from SeeAgents (docs/MOBILE.md stage 4) ──
  getApprovals: () => request<Approval[]>('/api/approvals'),
  /** `answers` (question text → chosen label, several joined by ", ") answers a question. */
  answerApproval: (id: string, decision: 'allow' | 'deny' | 'allow_always', answers?: Record<string, string>) =>
    post<{ ok: boolean }>(`/api/approvals/${enc(id)}`, answers ? { decision, answers } : { decision }),

  // ── updates / app ──
  checkUpdates: () => request<UpdateStatus>('/api/update/check?force=1'),
  /** Not in the v1 contract yet; the desktop shell may add it. Callers must tolerate failure. */
  /** Start or end the system's dictation in the desktop app. */
  dictate: () => post<{ ok: boolean }>('/api/app/dictation'),
  /** The update the desktop app has downloaded; `null` without one. */
  getAppUpdate: (signal?: AbortSignal) => request<AppUpdate | null>('/api/app/update', { signal }),
  installAppUpdate: () => post<{ ok: boolean }>('/api/app/update'),
  quitApp: () => post<{ ok: boolean }>('/api/app/quit'),
};
