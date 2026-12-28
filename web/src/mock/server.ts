import { promptHash } from '../lib/checkpoints';
// In-browser stand-in for the backend, used only in mock mode (loaded lazily, never in a normal build path).
import { ApiError } from '../api';
import { mockWorktrees } from './worktrees';
import { mockGit } from './git';
import type { ReviewArea } from '../types';
import { deepMerge } from '../lib/poll';
import type { LiveSnapshot } from '../lib/live';
import type { ConversationLink } from '../lib/conversations';
import type { AccountProfile, ChatEvent, DeepPartial, OAuthSessionView, PairingOffer, Preview, PreviewOverview, ProviderKind, PublicAccount, RemoteStatus, Settings } from '../types';
import {
  mockPullRequests,
  DEFAULT_SETTINGS,
  META,
  SESSIONS,
  buildAccounts,
  buildBoard,
  buildDashboard,
  findSession,
  sessionEvents,
  subagentEvents,
} from './fixtures';

const params = typeof location === 'undefined' ? new URLSearchParams() : new URLSearchParams(location.search);
/** `?mock=1&empty=1` shows first-run; `&down=1` simulates an unreachable backend. */
const EMPTY = params.get('empty') === '1';
const DOWN = params.get('down') === '1';

// `?labs=1`: the phone experiment is on from the start.
let settings: Settings = params.has('labs') ? { ...DEFAULT_SETTINGS, labs: { phone: true } } : DEFAULT_SETTINGS;
let accounts: PublicAccount[] = EMPTY ? [] : buildAccounts();
const selectedAccounts: Partial<Record<ProviderKind, string>> = {};
const profileStates = new Map<string, AccountProfile['state']>();
const firstClaude = accounts.find((a) => a.provider === 'claude');
if (firstClaude) profileStates.set(firstClaude.id, 'ready');
function mockProfile(a: PublicAccount): AccountProfile {
  const state = a.provider === 'claude' && a.email ? profileStates.get(a.id) ?? 'none' : 'unsupported';
  const dir = state === 'none' || state === 'unsupported' ? null : `/demo/profiles/${a.id}`;
  return { account_id: a.id, provider: a.provider, state, dir,
    login_command: dir ? `CLAUDE_CONFIG_DIR='${dir}' claude auth login` : null,
    logout_command: dir ? `CLAUDE_CONFIG_DIR='${dir}' claude auth logout` : null,
    login_email: state === 'ready' ? a.email : null };
}
const oauth = new Map<string, { view: OAuthSessionView; polls: number }>();
const claudeLogins = new Map<string, number>();

// Phone access: an in-memory stand-in with one fake phone after the first QR.
let remote: RemoteStatus = { enabled: false, address: null, relay_url: null, relay_connected: false, direct: { on: false, url: null, state: 'off' }, lan_http: false, offer_expires_at: null, devices: [], max_devices: 5 };
function mockRemote(method: string, seg: string[], body?: unknown): unknown {
  if (seg[1] === 'pair') {
    const expires = new Date(Date.now() + 5 * 60_000).toISOString();
    remote = {
      ...remote,
      enabled: true,
      address: '192.168.0.10:4748',
      offer_expires_at: expires,
      devices: remote.devices.length ? remote.devices : [{ id: 'p1', name: 'iPhone', paired_at: new Date().toISOString(), last_seen: null }],
    };
    const qr = '<svg xmlns="http://www.w3.org/2000/svg" width="240" height="240"><rect width="240" height="240" fill="#fff"/><rect x="20" y="20" width="60" height="60"/><rect x="160" y="20" width="60" height="60"/><rect x="20" y="160" width="60" height="60"/></svg>';
    // `?paired=1`: a phone uses the QR a moment later.
    if (new URLSearchParams(location.search).has('paired')) setTimeout(() => {
      remote = { ...remote, offer_expires_at: null, devices: [...remote.devices, { id: 'p2', name: 'Galaxy', paired_at: new Date().toISOString(), last_seen: null }] };
    }, 2500);
    const offer: PairingOffer = { url: 'http://192.168.0.10:4748/#p=demo&d=d_00000000000000000000000000000000', qr_svg: qr, address: remote.address ?? '', expires_at: expires, via: remote.direct.on ? 'relay' : 'lan' };
    return offer;
  }
  if (seg[1] === 'disable') remote = { ...remote, enabled: false, address: null, offer_expires_at: null };
  if (seg[1] === 'direct' && seg[2] === 'open-tailscale') return { ok: true };
  if (seg[1] === 'direct' && method === 'PUT') {
    const on = Boolean((body as { on?: boolean } | undefined)?.on);
    // `?direct=needs_approval` shows one of the steps on the demo server.
    const state = (new URLSearchParams(location.search).get('direct') ?? 'ready') as RemoteStatus['direct']['state'];
    remote = {
      ...remote,
      enabled: on || remote.enabled,
      offer_expires_at: null,
      direct: on
        ? { on, state, confirmed: true, url: state === 'ready' ? 'https://my-mac.example.ts.net' : null, approve_url: 'https://login.tailscale.com/f/funnel', detail: 'listener already exists' }
        : { on, state: 'off', url: null },
    };
  }
  if (seg[1] === 'lan' && method === 'PUT') remote = { ...remote, lan_http: Boolean((body as { allow?: boolean } | undefined)?.allow) };
  if (seg[1] === 'relay' && method === 'PUT') remote = { ...remote, relay_url: ((body as { url?: string } | undefined)?.url ?? null) || null };
  if (seg[1] === 'devices' && method === 'DELETE') remote = { ...remote, devices: remote.devices.filter((d) => d.id !== seg[2]) };
  return remote;
}

let previews: Preview[] = [];
function mockPreviews(method: string, seg: string[], body?: unknown): PreviewOverview {
  const { port = 0, hours = 1 } = (body ?? {}) as { port?: number; hours?: number };
  const gone = method === 'DELETE' ? Number(seg[1]) : port;
  previews = previews.filter(p => p.port !== gone && Date.parse(p.ends_at) > Date.now());
  if (method === 'POST') previews.push({ port, ends_at: new Date(Date.now() + hours * 3_600_000).toISOString(),
    addresses: [{ kind: 'tailnet', address: `100.64.0.10:${48100 + port % 100}` }] });
  return { phone_access: remote.enabled, phones: remote.devices.length, kinds: ['tailnet'], lan_blocked: false, max: 10, previews: [...previews] };
}

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

// Mock live view: a send streams a canned reply in uneven bursts, and the transcript
// picks up the message and the reply a little later, like a real session file.
const extra = new Map<string, ChatEvent[]>();
const snapshots = new Map<string, LiveSnapshot>();
const empty: LiveSnapshot = { version: 0, running: false, user: null, text: '', done: false, segment: 0 };
const subscribers = new Map<string, Set<(s: LiveSnapshot) => void>>();
const replies = new Map<string, Promise<void>>();
/** Sessions whose streaming reply was stopped from the composer. */
const stopRequests = new Set<string>();
const REPLY =
  'Sure — here is the plan.\n\n1. Read the transcript poller and find where it waits.\n2. Stream the reply while it is written, so nothing jumps.\n\n```ts\nconst live = useLiveFeed(ref, enabled);\n```\n\nThat keeps the view **smooth** while the file catches up.';

function appendExtra(key: string, kind: string, text: string, turn_id?: string) {
  const list = extra.get(key) ?? [];
  list.push({ offset: 1_000_000 + list.length, index: 0, kind, text, file: '', failed: false, timestamp: new Date().toISOString(), ...(turn_id ? { turn_id } : {}) });
  extra.set(key, list);
}

async function mockReply(key: string, prompt: string, at: number) {
  const user = { text: prompt, at };
  const segment = (snapshots.get(key)?.segment ?? 0) + 1;
  const turn_id = `mock-turn-${segment}`;
  stopRequests.delete(key);
  const publish = (text: string, done: boolean, end_reason?: 'interrupted') => {
    const next: LiveSnapshot = { text, done, running: !done, user, segment, turn_id, version: (snapshots.get(key)?.version ?? 0) + 1, ...(end_reason ? { end_reason } : {}), ...(done && !end_reason && key.startsWith('claude:') && settings.sessions.promptSuggestions !== false ? { suggestion: 'Start with step 1 and show me the diff' } : {}) };
    snapshots.set(key, next);
    for (const observer of subscribers.get(key) ?? []) observer(next);
  };
  const tag = prompt.match(/seeagents-draft-[a-z0-9-]+/)?.[0];
  const reply = tag ? '```' + tag + '\nImprove review workflow\n\nAdd staging controls and diff comparison.\n```' : REPLY;
  publish('', false);
  setTimeout(() => appendExtra(key, 'user', prompt), 900);
  await delay(700);
  let i = 0;
  while (i < reply.length) {
    if (stopRequests.delete(key)) {
      publish(reply.slice(0, i), true, 'interrupted');
      await delay(1200);
      if (i) appendExtra(key, 'assistant', reply.slice(0, i), turn_id);
      appendExtra(key, 'interrupted', '', turn_id);
      return;
    }
    i = Math.min(reply.length, i + 4 + Math.floor(Math.random() * 40));
    publish(reply.slice(0, i), false);
    await delay(80 + Math.random() * 260);
  }
  publish(reply, true);
  await delay(1200);
  appendExtra(key, 'assistant', reply);
}

export async function mockLive(provider: string, id: string, onSnap: (s: LiveSnapshot) => void, signal: AbortSignal, snapshotOnly = false): Promise<void> {
  if (signal.aborted) return;
  const key = `${provider}:${id}`;
  onSnap(snapshots.get(key) ?? empty);
  if (snapshotOnly || signal.aborted) return;
  const listeners = subscribers.get(key) ?? new Set();
  subscribers.set(key, listeners);
  listeners.add(onSnap);
  await new Promise<void>(resolve => signal.addEventListener('abort', () => resolve(), { once: true }));
  listeners.delete(onSnap);
  if (!listeners.size) subscribers.delete(key);
}
const attachmentImages = new Map<string, string>();
const notFound = () => new ApiError(404, 'not found');
const conversationLinks: ConversationLink[] = [];
const permPicks = new Map<string, Record<string, string>>();
const permOpt = (id: string, level: 'safe' | 'caution' | 'danger') => ({ id, label: id, description: id, level });
const PERM_CATALOG = {
  claude: [{ id: 'mode', label: 'Mode', default: 'manual', options: [permOpt('manual', 'safe'), permOpt('acceptEdits', 'caution'), permOpt('plan', 'safe'), permOpt('auto', 'caution'), permOpt('dontAsk', 'safe'), permOpt('bypassPermissions', 'danger')] }],
  codex: [
    { id: 'approval', label: 'Approval', default: 'on-request', options: [permOpt('untrusted', 'safe'), permOpt('on-request', 'safe'), permOpt('auto-review', 'caution'), permOpt('never', 'danger')] },
    { id: 'sandbox', label: 'Sandbox', default: null, options: [permOpt('read-only', 'safe'), permOpt('workspace-write', 'caution'), permOpt('danger-full-access', 'danger')] },
  ],
  antigravity: [{ id: 'mode', label: 'Mode', default: 'default', options: [permOpt('default', 'safe'), permOpt('accept-edits', 'caution'), permOpt('plan', 'safe'), permOpt('auto', 'caution'), permOpt('bypass', 'danger')] }],
};

export async function mockRequest(method: string, fullPath: string, body: unknown): Promise<unknown> {
  await delay(60 + Math.random() * 120);
  if (DOWN) throw new ApiError(0, 'mock: backend unreachable');
  const [path, query = ''] = fullPath.split('?');
  const q = new URLSearchParams(query);
  const lang = q.get('lang') ?? 'en';
  const seg = path.replace(/^\/api\//, '').split('/').map(decodeURIComponent);
  const dashboard = () => buildDashboard(accounts, lang);
  const data = (body ?? {}) as Record<string, unknown>;

  if (method === 'POST' && path === '/api/temporary-chat') {
    return { text: 'Demo reply' };
  }

  if (seg[0] === 'conversations') {
    if (method === 'POST' && seg[1] === 'switch') {
      const from = data.source as { provider: string; id: string };
      const source = findSession(from.provider, from.id);
      if (!source) throw notFound();
      const id = `mock-switch-${Date.now()}`;
      const target = String(data.target) as typeof source.session.provider;
      SESSIONS.push({
        ...source,
        session: { ...source.session, id, provider: target, title: source.session.title, status: 'running', writer: 'alive', limit: undefined, managed: true, subagents: [] },
        ageSeconds: 0,
        base: [{ offset: 0, index: 0, kind: 'user', text: `[SeeAgents handoff ${id}]\nContinue the previous work.`, file: '', failed: false, timestamp: new Date().toISOString() }],
        subEvents: {},
      });
      const link = { from: { provider: source.session.provider, id: source.session.id }, to: { provider: target, id },
        title: source.session.title, marker: id, pending: false, started_at: Math.floor(Date.now() / 1000) };
      conversationLinks.push(link);
      return link;
    }
    return conversationLinks;
  }

  const selectionFor = (p: ProviderKind) => ({
    active: selectedAccounts[p] ?? null,
    eligible: accounts.filter(a => a.provider === p && a.source !== 'manual').map(a => a.id),
    customized: !!selectedAccounts[p],
  });
  if (path === '/api/accounts/selections') return { codex: selectionFor('codex'), claude: selectionFor('claude'), antigravity: selectionFor('antigravity') };
  if (method === 'POST' && seg[0] === 'accounts' && seg[2] === 'use') {
    const a = accounts.find(a => a.id === seg[1]);
    if (!a || !selectionFor(a.provider).eligible.includes(a.id)) throw new ApiError(409, 'quota_account_unavailable');
    selectedAccounts[a.provider] = a.id;
    return selectionFor(a.provider);
  }
  if (method === 'POST' && seg[0] === 'accounts' && seg[2] === 'use-default') {
    delete selectedAccounts[seg[1] as ProviderKind];
    return {};
  }
  if (seg[0] === 'attachments') {
    if (method === 'POST' && seg[1] === 'file') {
      return { path: '/demo/attachments/' + crypto.randomUUID() + '--' + q.get('name') };
    }
    if (method === 'POST' && !seg[1]) {
      const preview = String(data.data);
      const name = crypto.randomUUID() + '.' + (/^data:image\/(png|gif|webp);/.exec(preview)?.[1] ?? 'jpg');
      attachmentImages.set(name, preview);
      return { path: '/demo/attachments/' + name };
    }
    if (method === 'GET' && seg[2] === 'preview' && attachmentImages.has(seg[1])) return { data: attachmentImages.get(seg[1]) };
    throw notFound();
  }
  if (path === '/api/app/update') return null;
  if (path === '/api/diagnostics/responsiveness') return [];
  if (path === '/api/pull-requests') return { pull_requests: mockPullRequests(data.urls as string[]) };
  if (seg[0] === 'usage') {
    const page = (rows: unknown[]) => ({ rows, skipped: { oversized: 0, unparsable: 0, unreadable_files: 0 } });
    if (EMPTY) return page([]);
    const days = Math.min(120, Math.max(1, Number(q.get('days') ?? 30)));
    // Busy weekdays, quiet weekends; the same picture on every load.
    const models = [['claude', 'claude-opus-5-5', 1.6], ['codex', 'gpt-5.3-codex', 1.1], ['antigravity', 'gemini-demo', .5]] as const;
    return page(Array.from({ length: days }, (_, i) => {
      const day = new Date(Date.now() - i * 86400000);
      const busy = [.2, 1, .8, 1.3, .9, .7, .15][day.getDay()] * (1 + ((i * 7) % 5) / 6);
      return models.map(([provider, model, share], n) => {
        const load = Math.round(busy * share * 100) / 100;
        return { day: day.toISOString().slice(0, 10), provider, model, project: ['api-server', 'docs-site', 'quota-core'][(i + n) % 3],
          input: Math.round(180000 * load), output: Math.round(46000 * load), cache_write: 0,
          cache_read: Math.round(1300000 * load), cost: 1.4 * load, price_source: n === 2 ? 'estimate' : 'list' };
      });
    }).flat());
  }
  if (seg[0] === 'worktrees') return mockWorktrees(method, seg, q, data);
  if (seg[0] === 'profiles') {
    if (method === 'GET') return accounts.map(mockProfile);
    const a = accounts.find((a) => a.id === seg[1]);
    if (!a || a.provider !== 'claude' || !a.email) throw notFound();
    profileStates.set(a.id, 'needs_login');
    return mockProfile(a);
  }
  if (seg[0] === 'models') {
    return {
      claude: { models: [{ id: 'fable', label: 'Fable 5.2', efforts: [], fast: [] }, { id: 'opus', label: 'Opus 5.6', efforts: [], fast: [] }, { id: 'sonnet', label: 'Sonnet 5.6', efforts: [], fast: [] }], efforts: ['low', 'medium', 'high', 'xhigh', 'max'], fast: [{ id: 'fast', name: 'Fast', description: 'Faster output' }], default_model: 'opus', default_effort: null },
      antigravity: { models: [{ id: 'gemini-demo-neon', label: 'Gemini Demo Neon', efforts: ['low', 'medium', 'high', 'xhigh'], fast: [] }, { id: 'gemini-demo-orchestrator', label: 'Orchestrator (Demo)', efforts: [], fast: [] }], efforts: [], fast: [], default_model: null, default_effort: null },
      codex: { models: [{ id: 'gpt-demo', label: 'GPT-Demo', efforts: ['low', 'medium', 'high', 'xhigh', 'max'], fast: [{ id: 'priority', name: 'Fast', description: '2x speed' }, { id: 'ultrafast', name: 'Ultrafast', description: 'Fastest' }] }], efforts: ['low', 'medium', 'high'], fast: [], default_model: 'gpt-demo', default_effort: 'medium' },
    };
  }
  if (seg[0] === 'artifacts') {
    const items = [['report.html', 'created', true], ['notes/plan.md', 'edited', true], ['old-draft.html', 'deleted', false]].map(([file, action, exists]) => ({
      path: `/demo/projects/docs-site/${file}`, name: String(file).split('/').pop(), action, exists, provider: 'claude',
      session_id: 'demo', session_title: 'Tidy up the deploy script', cwd: '/demo/projects/docs-site', at: new Date().toISOString(),
    }));
    return { items, total: items.length, partial: false };
  }
  if (seg[0] === 'permission-modes') return PERM_CATALOG;
  if (seg[0] === 'sessions' && seg[3] === 'permission-mode') {
    const k = `${seg[1]}:${seg[2]}`;
    if (method === 'POST') {
      const picks = { ...(permPicks.get(k) ?? {}), ...((data as { picks?: Record<string, string> }).picks ?? {}) };
      permPicks.set(k, picks);
      return { picks, applies: seg[1] === 'codex' ? 'next_turn' : 'now' };
    }
    return { picks: permPicks.get(k) ?? {} };
  }
  if (seg[0] === 'commands') {
    return [
      { name: 'model', description: '', kind: 'app', scope: 'app', insert: '' },
      { name: 'effort', description: '', kind: 'app', scope: 'app', insert: '' },
      { name: 'new', description: '', kind: 'app', scope: 'app', insert: '' },
      { name: 'stop', description: '', kind: 'app', scope: 'app', insert: '' },
      { name: 'review', description: 'Review the current diff for bugs', kind: 'skill', scope: 'project', insert: '/review ' },
      { name: 'git:ship', description: 'Commit, push and open a PR', kind: 'command', scope: 'user', insert: '/git:ship ' },
    ];
  }
  if (seg[0] === 'sessions' && seg[1] === 'shell') {
    const cmd = String((data as { command?: string }).command ?? '');
    return { exit_code: 0, stdout: `demo output of: ${cmd}\n`, stderr: '', truncated: false, timed_out: false, cwd: '/demo' };
  }
  if (seg[0] === 'search') {
    const terms = (q.get('q') ?? '').toLowerCase().split(/\s+/).filter(Boolean);
    const provider = terms.find((w) => w.startsWith('provider:'))?.slice(9);
    const project = terms.find((w) => w.startsWith('project:'))?.slice(8);
    const words = terms.filter((w) => !/^(provider|project|date):/.test(w));
    const hits = EMPTY ? [] : Object.values(buildBoard().groups).flat().flatMap((s) => {
      if (provider && s.provider !== (provider === 'agy' ? 'antigravity' : provider)) return [];
      if (project && !(s.cwd ?? '').toLowerCase().includes(project)) return [];
      const session = findSession(s.provider, s.id);
      const matches = session ? sessionEvents(session).filter((e) =>
        ['user', 'assistant'].includes(e.kind) && words.every((w) => e.text.toLowerCase().includes(w))) : [];
      if (words.length && !matches.length) return [];
      return [{ provider: s.provider, id: s.id, title: s.title, cwd: s.cwd ?? '', updated_at: s.updated_at,
        role: matches[0]?.kind === 'assistant' ? 'assistant' : 'user', snippet: words.length ? matches[0]?.text.slice(0, 160) ?? '' : '',
        matches: words.length ? matches.length : 0,
        message: words.length && matches[0] ? `${matches[0].offset}:${matches[0].index}` : undefined }];
    });
    const limit = Number(q.get('limit') ?? 40);
    return { hits: hits.slice(0, limit), partial: false, more: hits.length > limit, indexing: false };
  }
  if (seg[0] === 'pick-folder') return { path: '/demo/project' };
  if (seg[0] === 'terminal' && seg[1] === 'ticket' && method === 'POST') {
    const req = body as { id: string; cwd: string };
    if (!/^(?:\/|[A-Za-z]:[\\/])/.test(req.cwd)) throw new Error('bad_folder');
    return { ticket: 'mock-terminal-ticket', term: req.id };
  }
  if (seg[0] === 'terminal' && method === 'DELETE') return { closed: true };
  if (seg[0] === 'history') {
    const words = String(data.q ?? q.get('q') ?? '').toLowerCase().split(/\s+/).filter(Boolean);
    const excluded = new Set(Array.isArray(data.exclude) ? data.exclude : []);
    const day = 86_400_000;
    const all = [
      { provider: 'claude', id: 'old-1111', title: 'Migrate the billing tables', cwd: '/demo/billing', folder: 'billing', updated_at: new Date(Date.now() - 3 * day).toISOString() },
      { provider: 'codex', id: 'old-2222', title: 'Add dark mode to settings', cwd: '/demo/web', folder: 'web', updated_at: new Date(Date.now() - 9 * day).toISOString() },
      { provider: 'claude', id: 'old-3333', title: 'Write release notes for 0.9', cwd: '/demo/docs', folder: 'docs', updated_at: new Date(Date.now() - 40 * day).toISOString() },
    ];
    const items = all.filter(i => !excluded.has('project:' + i.cwd)).filter(i => !q.get('folder') || q.get('folder') === 'project:' + i.cwd).filter(i => (!data.past && q.get('past') !== 'true') || Date.parse(i.updated_at) < Date.now() - 30 * day).filter((i) => words.every((w) => `${i.title} ${i.folder} ${i.cwd} ${i.provider}`.toLowerCase().includes(w)));
    return { items, total: items.length };
  }
  if (seg[0] === 'board') {
    const board = buildBoard();
    return EMPTY ? { ...board, groups: { running: [], needs: [], failed: [], stopped: [], done: [] }, hidden_done: 0 } : board;
  }
  if (seg[0] === 'meta') return META;
  if (method === 'GET' && path === '/api/schedules') return [];
  if (method === 'GET' && path === '/api/schedules/lost') return { lost: null };
  if (seg[0] === 'approvals') {
    if (method === 'POST') return { ok: true };
    if (EMPTY) return [];
    return [
      { id: 'demo-approval', provider: 'claude', session_id: 'demo', tool: 'Bash', detail: 'npm run test -- --watch=false', project: 'web', created_at: new Date().toISOString() },
    ];
  }
  if (seg[0] === 'notices') {
    if (EMPTY) return { last: 0, notices: [] };
    const at = (m: number) => new Date(Date.now() - m * 60_000).toISOString();
    return {
      last: 4,
      notices: [
        { seq: 1, at: at(42), kind: 'done', key: null, project: 'docs', title: 'Write release notes' },
        { seq: 2, at: at(20), kind: 'failed', key: null, project: 'api', title: 'Migrate billing tables' },
        { seq: 3, at: at(6), kind: 'needs', key: null, project: 'web', title: 'Which theme should be default?' },
        { seq: 4, at: at(1), kind: 'approval', key: null, project: 'web', title: 'Bash: npm run test' },
      ],
    };
  }
  if (seg[0] === 'remote') return mockRemote(method, seg, data);
  if (seg[0] === 'previews') return mockPreviews(method, seg, data);
  if (seg[0] === 'settings') {
    if (method === 'PATCH') {
      if (data.phoneSessions && !Array.isArray(data.phoneSessions)) {
        const [key, shared] = Object.entries(data.phoneSessions)[0];
        const list = new Set(settings.phoneSessions);
        if (shared) list.add(key); else list.delete(key);
        settings = { ...settings, phoneSessions: [...list] };
      } else settings = deepMerge(settings, body as DeepPartial<Settings>);
    }
    return settings;
  }
  if (seg[0] === 'dashboard' || seg[0] === 'refresh') return dashboard();
  if (seg[0] === 'discover') {
    const added = accounts.length === 0 ? 4 : 0;
    if (added) accounts = buildAccounts();
    return { added, updated: added ? 0 : accounts.length, unsaved: 0, known: 0, skipped: [], dashboard: dashboard() };
  }
  if (seg[0] === 'news') return dashboard().news;
  if (seg[0] === 'update') {
    return {
      current_version: META.version,
      current_commit: 'demo',
      latest_version: META.version,
      latest_commit: 'demo',
      update_available: false,
      update_kind: null,
      release_notes: null,
      release_url: null,
      download_url: null,
      install_mode: 'binary',
      can_self_update: false,
      repo_dir: null,
      prefs: { auto_check: true, auto_install_releases: true },
      updating: false,
      progress: null,
      last_error: null,
      checked_at: new Date().toISOString(),
    };
  }
  if (seg[0] === 'accounts') {
    if (method === 'POST' && seg.length === 1) {
      const base = buildAccounts()[0];
      const id = `demo-account-manual-${accounts.length + 1}`;
      const provider = data.provider as ProviderKind;
      accounts = [
        ...accounts,
        {
          ...base,
          id,
          provider,
          provider_name: provider.charAt(0).toUpperCase() + provider.slice(1),
          source: 'manual',
          label: String(data.label ?? 'Demo'),
          plan: (data.plan as string) ?? null,
          email: null,
          banked_resets: [],
          windows: [],
        },
      ];
      return { id };
    }
    const at = accounts.findIndex((a) => a.id === seg[1]);
    if (at < 0) throw notFound();
    if (seg[2] === 'refresh') return dashboard();
    if (method === 'PATCH') {
      accounts = accounts.map((a, i) => (i === at ? { ...a, ...(data as Partial<PublicAccount>) } : a));
      return undefined;
    }
    if (method === 'DELETE') {
      accounts = accounts.filter((_, i) => i !== at);
      return undefined;
    }
  }
  if (seg[0] === 'claude-login') {
    if (!seg[1]) {
      const id = `login-demo${claudeLogins.size + 1}`;
      claudeLogins.set(id, 0);
      return { id, command: `$env:CLAUDE_CONFIG_DIR='~/.seeagents/profiles/${id}'; claude auth login`, cli_found: true, opened: true };
    }
    if (method === 'DELETE') { claudeLogins.delete(seg[1]); return undefined; }
    const polls = claudeLogins.get(seg[1]);
    if (polls === undefined) throw notFound();
    claudeLogins.set(seg[1], polls + 1);
    if (polls < 2) return { status: 'waiting' };
    if (accounts.length === 0) accounts = buildAccounts().slice(0, 1);
    return { status: 'completed', email: 'demo@example.com', added: 1 };
  }
  if (seg[0] === 'oauth') {
    if (seg[1] === 'start') {
      const id = `demo-oauth-${oauth.size + 1}`;
      const provider = data.provider as ProviderKind;
      const view: OAuthSessionView = {
        id,
        provider,
        workflow: provider === 'claude' ? 'manual_code' : 'browser_callback',
        auth_url: 'https://example.invalid/demo-sign-in',
        status: 'waiting',
        account_id: null,
        error: null,
      };
      oauth.set(id, { view, polls: 0 });
      return view;
    }
    const entry = oauth.get(seg[2]);
    if (!entry) throw notFound();
    const complete = () => {
      entry.view = { ...entry.view, status: 'completed', account_id: accounts[0]?.id ?? 'demo-account-1' };
      if (accounts.length === 0) accounts = buildAccounts().slice(0, 1);
    };
    if (seg[3] === 'open') return { ok: true };
    if (seg[3] === 'code') {
      complete();
      return { account_id: entry.view.account_id, label: 'Demo' };
    }
    entry.polls += 1;
    if (entry.view.workflow === 'browser_callback' && entry.polls >= 3) complete();
    return entry.view;
  }
  if (seg[0] === 'app') return { ok: true };
  if (seg[0] === 'sessions') {
    if (seg[3] === 'open-folder' && method === 'POST') return { ok: true };
    if (method === 'POST' && seg[1] === 'trash') {
      const session = findSession(String(data.provider), String(data.id));
      if (!session) throw notFound();
      SESSIONS.splice(SESSIONS.indexOf(session), 1);
      const at = conversationLinks.findIndex(l => l.to.id === session.session.id);
      if (at >= 0) conversationLinks.splice(at, 1);
      return { ok: true, moved: 1, checkpoints_left: false };
    }
    if (seg[1] === 'focus') {
      const m = findSession(String(data.provider), String(data.id));
      return { ok: Boolean(m && m.session.writer === 'alive'), method: 'mock' };
    }
    if (seg[1] === 'send') {
      const m = findSession(String(data.provider), String(data.session_id));
      if (!m) throw notFound();
      const running = m.session.status === 'running';
      m.session.managed = true;
      m.lastActivityAt = Date.now();
      const key = `${m.session.provider}:${m.session.id}`;
      const at = Date.now();
      const queued = (replies.get(key) ?? Promise.resolve()).then(() => mockReply(key, String(data.prompt), at));
      replies.set(key, queued);
      void queued.finally(() => { if (replies.get(key) === queued) replies.delete(key); });
      return { ok: true, mode: running ? 'native_cli_queued' : 'native_cli', target: 'mock', auto_sent: true, hint: null };
    }
    if (seg[1] === 'stop') {
      stopRequests.add(`${data.provider}:${data.session_id}`);
      return { ok: true, stopped: true };
    }
    if (seg[1] === 'handoff') {
      const source = findSession(String(data.provider), String(data.session_id));
      const account = accounts.find((a) => a.enabled && a.provider === data.provider && profileStates.get(a.id) === 'ready');
      if (!source?.session.limit || !account) throw new ApiError(400, 'no_ready_account');
      const id = `mock-handoff-${Date.now()}`;
      SESSIONS.push({
        ...source,
        session: { ...source.session, id, title: 'Continue: ' + source.session.title, status: 'running', writer: 'alive', limit: undefined, managed: true, subagents: [] },
        ageSeconds: 0,
        base: [{ offset: 0, index: 0, kind: 'user', text: 'Continue the previous work (demo).', file: '', failed: false, timestamp: new Date().toISOString() }],
        subEvents: {},
      });
      return { ok: true, session_id: id, account_id: account.id, account_label: account.label, cwd: source.session.cwd };
    }
    if (seg[1] === 'new') return { ok: true, provider: data.provider, cwd: data.cwd ?? '/demo/projects', hint: null };
    const m = findSession(seg[1], seg[2]);
    if (!m) throw notFound();
    if (seg[3] === 'live' && q.get('snapshot') === 'true') return snapshots.get(m.session.provider + ':' + m.session.id) ?? empty;
    if (seg[3] === 'diff' || seg[3] === 'git') return mockGit(`${seg[1]}:${seg[2]}`, seg[4] || seg[3], (q.get('area') ?? 'all') as ReviewArea, data, m.session.cwd ?? '/demo/projects');
    if (seg[3] === 'subagents') {
      const events = subagentEvents(m, seg[4]);
      if (!events) throw notFound();
      return {
        provider: m.session.provider,
        session_id: m.session.id,
        agent_id: seg[4],
        summary: m.session.subagents.find((s) => s.agent_id === seg[4]) ?? null,
        events,
        has_older: false,
      };
    }
    if (seg[3] === 'checkpoints') {
      if (seg[4] === 'preview') return { tree: 'demo-tree', total: 3, files: [
        { path: 'src/index.ts', change: 'modify' }, { path: 'src/new.ts', change: 'remove' }, { path: 'src/old.ts', change: 'restore' },
      ] };
      const messages = sessionEvents(m).filter((e) => e.kind === 'user');
      return { repo: Boolean(m.session.cwd), conversation: seg[1] !== 'antigravity', checkpoints: [
        ...messages.map((e, i) => ({ n: i + 1, kind: 'turn', at: Date.parse(e.timestamp) - 100, prompt_hash: promptHash(e.text), partial: false, skipped: 0 })),
        { n: messages.length + 1, kind: 'rewind', at: Date.now(), prompt_hash: promptHash('#1'), partial: false, skipped: 0 },
      ] };
    }
    if (seg[3] === 'rewind') {
      const conversation = data.conversation as { offset: number; prompt: string; after?: boolean } | undefined;
      let id: string | null = null;
      if (conversation) {
        const history = [...sessionEvents(m), ...(extra.get(`${m.session.provider}:${m.session.id}`) ?? [])]
          .filter(e => conversation.after ? e.offset <= conversation.offset : e.offset < conversation.offset);
        id = `mock-fork-${Date.now()}`;
        const offset = (history.at(-1)?.offset ?? 0) + 1;
        const timestamp = new Date().toISOString();
        const base = [...history,
          { offset, index: 0, kind: 'user', text: conversation.prompt, file: '', failed: false, timestamp },
          { offset: offset + 1, index: 0, kind: 'assistant', text: REPLY, file: '', failed: false, timestamp },
        ];
        SESSIONS.push({ ...m, session: { ...m.session, id, status: 'done', writer: 'absent', managed: false, subagents: [] }, ageSeconds: 0, base, live: undefined, subEvents: {} });
        const link = conversationLinks.find(l => l.to.id === m.session.id);
        if (link) conversationLinks.unshift({ ...link, to: { provider: m.session.provider, id }, branch: true });
      }
      return { restored: data.checkpoint ? { undo: 99, written: 2, removed: 1, failed: [] } : null, session_id: id, error: null };
    }
    if (seg[3] === 'events') {
      const all = [...sessionEvents(m), ...(extra.get(`${m.session.provider}:${m.session.id}`) ?? [])];
      const limit = Number(q.get('limit') ?? 400);
      const before = q.get('before');
      const visible = before === null ? all : all.filter((e) => e.offset < Number(before));
      const page = visible.slice(-limit);
      return { events: page, has_older: visible.length > page.length, active_run: Boolean(m.session.managed) };
    }
  }
  throw notFound();
}
