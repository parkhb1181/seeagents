// Demo fixtures for mock mode. Everything here is invented: example.invalid e-mails,
// /demo/... paths and made-up session ids. Shapes mirror the Rust types.
import type {
  AgentStatus,
  BoardProvider,
  BoardSession,
  BoardSnapshot,
  BurnRecommendation,
  ChatEvent,
  DashboardResponse,
  Meta,
  ProviderKind,
  PublicAccount,
  PullRequestSummary,
  QuotaWindow,
  Settings,
  SubagentSummary,
  TokenUsage,
} from '../types';
import { countStatuses } from '../lib/status';
import { DEFAULT_SETTINGS as BASE_SETTINGS } from '../state/defaults';

export const DEFAULT_SETTINGS: Settings = { ...BASE_SETTINGS, launchAtLogin: true };

const HOUR = 3600_000;
const DAY = 24 * HOUR;
const iso = (offsetMs: number) => new Date(Date.now() + offsetMs).toISOString();

const tokens = (total: number): TokenUsage => ({
  input: Math.round(total * 0.08),
  output: Math.round(total * 0.04),
  cache_creation: Math.round(total * 0.1),
  cache_read: Math.round(total * 0.78),
  total,
  requests: Math.max(1, Math.round(total / 9000)),
  estimated: true,
});

type Ev = [kind: ChatEvent['kind'], text: string, file?: string, failed?: boolean, more?: Pick<ChatEvent, 'plan' | 'note'>];

/** The agent's step list, with `at` running (all done past the end). */
const steps = (at: number, ...texts: string[]): Ev => ['plan', '', '', false, { plan: { op: 'set', steps: texts.map((text, i) => ({
  text, status: i < at ? 'done' : i === at ? 'running' : 'pending',
})) } }];
const WORK = ['Read how the canvas is built', 'Draft the split screen', 'Check it at phone width', 'Compare it with the accounts screen', 'Send the screens'];

/** One reply that uses every kind of formatting, so each provider's look can be compared. */
const SHOWCASE: Ev[] = [
  ['user', 'Find and fix the session list sort bug, then sum up the changes in a table.'],
  ['command', 'rg -n "sort_by" src/sessions.rs'],
  ['result', '412:    list.sort_by(|a, b| b.modified.cmp(&a.modified));'],
  ['command', 'Read src/sessions.rs'],
  ['command', 'cargo test sessions::order'],
  ['result', 'test result: ok. 4 passed; 0 failed'],
  ['diff', '-    list.sort_by(|a, b| b.modified.cmp(&a.modified));\n+    list.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));', 'src/sessions.rs'],
  ['assistant', [
    '## Cause',
    '',
    'When **two sessions share a modified time**, `sort_by` keeps no fixed order, so the list reshuffled on every refresh.',
    '',
    '### Changes',
    '',
    '1. Ties are now broken by `id`.',
    '2. Added tests for:',
    '   - two equal times',
    '   - an empty list',
    '',
    '```rust',
    'list.sort_by(|a, b| {',
    '    b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id))',
    '});',
    '```',
    '',
    '| Item | Before | After |',
    '|---|---|---|',
    '| Equal-time order | Random | By `id` |',
    '| Tests | 2 | 4 |',
    '| Flicker on refresh | Yes | No |',
    '',
    '> Note: the other sort (`board.rs`) already used `then_with`.',
    '',
    'See the [Rust docs](https://doc.rust-lang.org/std/cmp/enum.Ordering.html#method.then_with) for details.',
  ].join('\n')],
];


function events(list: Ev[], startOffset = 0, ageMs = 10 * 60_000): ChatEvent[] {
  return list.map(([kind, text, file, failed, more], i) => ({
    offset: startOffset + i * 512,
    index: 0,
    kind,
    text,
    file: file ?? '',
    failed: failed ?? false,
    timestamp: iso(-ageMs + i * 4000),
    ...more,
  }));
}

function sub(
  agent_id: string,
  agent_type: string,
  description: string,
  status: AgentStatus,
  elapsed: number,
  tool_calls: number,
  total: number,
  now_doing: string,
  parent: string | null = null,
): SubagentSummary {
  return {
    agent_id,
    agent_type,
    description,
    status,
    finished: status === 'done',
    depth: parent ? 2 : 1,
    parent_agent_id: parent,
    model: null,
    started_at: iso(-elapsed * 1000),
    updated_at: iso(status === 'running' ? -3000 : -elapsed * 500),
    elapsed_seconds: elapsed,
    tool_calls,
    tokens: tokens(total),
    now_doing,
  };
}

interface MockSession {
  session: Omit<BoardSession, 'subagent_counts' | 'events' | 'age_seconds' | 'updated_at' | 'started_at'>;
  ageSeconds: number;
  lastActivityAt?: number;
  base: ChatEvent[];
  /** Appended one by one while the mock runs, to exercise live follow. */
  live?: Ev[];
  subEvents: Record<string, Ev[]>;
}

const SID = (n: number) => `demo-0000-4000-8000-00000000000${n}`;

function session(
  n: number,
  provider: BoardProvider,
  project: string,
  title: string,
  status: AgentStatus,
  extra: Partial<MockSession['session']> = {},
): MockSession['session'] {
  return {
    id: SID(n),
    provider,
    title,
    project,
    cwd: `/demo/projects/${project}`,
    model: provider === 'claude' ? 'claude-demo-large' : 'codex-demo-1',
    effort: 'medium',
    status,
    writer: status === 'running' || status === 'needs' ? 'alive' : 'absent',
    reported_status: null,
    doing: '',
    elapsed_seconds: 240,
    tool_calls: 6,
    tokens: tokens(180_000),
    own_tokens: tokens(120_000),
    context: { used: 142_000, window: 200_000 },
    subagents: [],
    orphan_subagent: false,
    managed: false,
    writer_app: null,
    ...extra,
  };
}

// A long history so "Load earlier" has several pages to fetch.
const longHistory: Ev[] = [['user', 'Port the status rules from the Python prototype into `sessions.rs`.']];
for (let i = 1; i <= 460; i += 1) {
  longHistory.push(['command', `cargo test sessions::case_${String(i).padStart(3, '0')}`]);
  longHistory.push(['result', i % 97 === 0 ? 'test result: FAILED. 1 failed' : 'test result: ok. 1 passed', '', i % 97 === 0]);
}

const demoPr = (n: number) => `https://github.com/demo/app/pull/${n}`;
const PR_TITLES = ['Show each session state by shape', 'Keep the list still while sessions update', 'Name the folder a session runs in', 'Release 2.4.0',
  'Read long transcripts in parts so that a session with many turns opens at once', 'Remember which folders are folded', 'Try a denser list', 'Move pinned sessions by keyboard'];

/** What GitHub would say about them. */
export function mockPullRequests(urls: string[]): PullRequestSummary[] {
  return urls.map((url, i) => url === demoPr(40) ? { url, title: 'Fix the flaky login test', state: 'draft', additions: 42, deletions: 7 }
    : { url, title: PR_TITLES[i % 8], state: i === 6 ? 'closed' : i === 7 ? 'open' : 'merged', additions: [2971, 19, 306, 225, 3293, 135, 88, 204][i % 8], deletions: [333, 4, 40, 57, 1059, 17, 61, 38][i % 8] });
}

export const SESSIONS: MockSession[] = [
  {
    session: session(1, 'claude', 'docs-site', 'Tidy up the deploy script', 'needs', {
      effort: 'medium',
      doing: '$ rm -rf dist && npm run build',
      writer_app: 'terminal',
      elapsed_seconds: 95,
      tool_calls: 2,
    }),
    ageSeconds: 40,
    base: events([
      ['user', 'Tidy up the deploy script. The build folder should be recreated every time.'],
      ['command', 'cat scripts/deploy.sh'],
      ['result', '42 lines'],
      ['command', 'ls dist'],
      ['result', '17 files'],
      ['assistant', 'The build folder has to be removed and rebuilt. Waiting for permission to run:\n\n```sh\nrm -rf dist && npm run build\n```'],
    ]),
    subEvents: {},
  },
  {
    session: session(2, 'claude', 'agent-board', 'Draft the wireframes', 'running', {
      effort: 'high',
      managed: true,
      doing: 'Waiting for two analysis results',
      elapsed_seconds: 260,
      tool_calls: 38,
      tokens: tokens(1_240_000),
      subagents: [
        { ...sub('sub-a', 'Explore', 'Map the quota collector', 'running', 72, 14, 52_000, 'Searching the web for quota APIs'), researching: true },
        sub('sub-b', 'Explore', 'Map the board data model', 'running', 123, 21, 88_000, 'Reading agentboard/limits.py'),
        sub('sub-b1', 'Explore', 'Find the lsof call sites', 'running', 31, 4, 9_000, 'grep -rn lsof agentboard/', 'sub-b'),
        sub('sub-c', 'web-fetch', 'Read the 60-30-10 colour article', 'done', 38, 3, 19_000, ''),
        sub('sub-d', 'general-purpose', 'Run the visual check on the canvas', 'needs', 54, 5, 12_000, 'Waiting for permission to run npx playwright'),
      ],
    }),
    ageSeconds: 2,
    base: events([
      ['user', 'Draft the wireframes.'],
      ['assistant', 'I will hand the two repository reviews to subagents and build the canvas outline meanwhile.\n\n- **Split** workspace first\n- then *Accounts* and *Settings*'],
      ['command', 'Task Explore: Map the quota collector'],
      ['command', 'Task Explore: Map the board data model'],
      ['command', 'Task web-fetch: Read the 60-30-10 colour article'],
      ['diff', '+{\n+  "screens": ["Split", "Single"]\n+}', 'project/canvas.json'],
      ['diff', `${'+<section>\n'.repeat(12)}-<div>`, 'project/Main.dc.html'],
      ['assistant', 'Waiting for the two analysis results.\n\n| Screen | State |\n|---|---|\n| Split | drafted |\n| Accounts | pending |'],
    ]),
    live: [
      ['command', 'ls project', '', false, { note: 'List the project files' }],
      ['result', 'canvas.json  Main.dc.html  Split.dc.html'],
      ['command', 'rg -n "screens" project/canvas.json', '', false, { note: 'Find where the screens are listed' }],
      ['result', '2:  "screens": ["Split", "Single"]'],
      steps(1, ...WORK),
      ['assistant', 'The quota review is back: reset times come from each provider, never from a proxy.'],
      ['diff', '+<aside aria-label="Sessions">\n+  <h2>Sessions</h2>\n+</aside>', 'project/Split.dc.html'],
      ['command', 'grep -n "token=" notes.txt'],
      ['result', 'notes.txt:3: token=[REDACTED]'],
      ['assistant', 'One secret-looking value in the notes was hidden before display.'],
    ],
    subEvents: {
      'sub-a': [
        ['user', 'List the API surface, the session scan and how quotas are collected.'],
        ['command', 'Read src/main.rs'],
        ['result', '987 lines'],
        ['command', 'grep -n "fn detect_is_live" src/sessions.rs'],
        ['result', '264: fn detect_is_live(…)'],
        ['assistant', 'Liveness is decided from the modification time only.'],
        ['command', 'Read src/providers/claude.rs'],
      ],
      'sub-b': [
        ['user', 'Summarise the status rules, transcript extraction and quota reading.'],
        ['command', 'Read agentboard/data.py'],
        ['assistant', 'The writer process is confirmed with lsof.'],
        ['command', 'Read agentboard/limits.py'],
      ],
      'sub-b1': [
        ['user', 'Find every lsof call site.'],
        ['command', 'grep -rn lsof agentboard/'],
        ['result', 'agentboard/process.py:41\nagentboard/process.py:88'],
      ],
      'sub-c': [
        ['user', 'Summarise the colour rule article.'],
        ['command', 'Fetch https://example.invalid/60-30-10'],
        ['assistant', 'Returned a three-line summary.'],
      ],
    },
  },
  {
    session: session(3, 'codex', 'quota-core', 'Move status rules into sessions.rs', 'running', {
      effort: 'high',
      managed: true,
      doing: '$ cargo test transcript',
      elapsed_seconds: 900,
      tool_calls: 930,
      tokens: tokens(2_600_000),
      subagents: [
        sub('rollout-w1', 'worker', 'Port the transcript parser', 'running', 220, 27, 140_000, 'cargo test transcript · fixing 2 failures'),
        sub('rollout-e1', 'explorer', 'Find the test cases', 'running', 40, 6, 21_000, 'Reading tests/test_tool_summary.py', 'rollout-w1'),
        sub('rollout-w2', 'worker', 'Port the redaction rules', 'done', 130, 11, 63_000, ''),
      ],
    }),
    ageSeconds: 4,
    base: events([
      ...longHistory,
      ['command', 'rg STALE_SECONDS'],
      ['result', '2 matches'],
      ['command', 'spawn_agent worker: Port the transcript parser'],
      ['diff', `${'+    let state = tail_state(&records);\n'.repeat(84)}${'-    // todo\n'.repeat(21)}`, 'src/sessions.rs'],
      ['diff', '+pub fn json_events() {}\n'.repeat(120), 'src/transcript.rs'],
      ['assistant', 'Status rules are in place; the parser port is running in a subagent.'],
    ]),
    subEvents: {
      'rollout-w1': [
        ['user', 'Move command and diff extraction into src/transcript.rs.'],
        ['command', 'Read agentboard/transcript.py'],
        ['diff', '+pub fn json_events() {}\n'.repeat(12), 'src/transcript.rs'],
        ['command', 'cargo test transcript'],
        ['result', '7 passed; 2 failed', '', true],
      ],
      'rollout-e1': [
        ['user', 'List the transcript-related tests.'],
        ['command', 'Read tests/test_tool_summary.py'],
        ['assistant', '14 cases to port.'],
      ],
      'rollout-w2': [
        ['user', 'Port the privacy rules.'],
        ['diff', '+pub fn redact() {}\n'.repeat(9), 'src/privacy.rs'],
      ],
    },
  },
  {
    session: session(4, 'claude', 'landing', '히어로 섹션 문구 다듬기', 'running', {
      effort: null,
      writer_app: 'desktop',
      doing: 'Comparing three headline options',
      elapsed_seconds: 60,
      tool_calls: 0,
      tokens: tokens(24_000),
    }),
    ageSeconds: 6,
    base: events([
      ['user', '히어로 섹션 문구 다듬어줘'],
      ['assistant', '문구 세 가지 안을 비교하는 중입니다.\n\n1. 모든 에이전트를 한 창에서\n2. 지금 어떤 계정을 쓸지 바로 알기\n3. 로컬에서만, 읽기 전용으로'],
    ]),
    subEvents: {},
  },
  {
    session: session(5, 'codex', 'api-server', 'Fix the broken tests', 'failed', {
      prs: [demoPr(40)],
      doing: '3 tests failed · exited 101',
      elapsed_seconds: 310,
      tool_calls: 2,
    }),
    ageSeconds: 14 * 60,
    base: events(
      [
        ['user', 'Fix the broken tests.'],
        ['command', 'cargo test'],
        ['result', '3 failed', '', true],
        ['command', 'cargo test -- --nocapture'],
        ['result', '3 tests failed · exited 101', '', true],
        ['assistant', 'Three tests in the `auth` module fail because of the token expiry timestamp.'],
      ],
      0,
      20 * 60_000,
    ),
    subEvents: {},
  },
  {
    session: session(6, 'claude', 'data-pipeline', 'Script to drop duplicate rows', 'failed', {
      limit: { reset_at: iso(2 * HOUR) },
      managed: true,
      doing: '$ python dedupe.py --dry-run',
      elapsed_seconds: 7200,
      tool_calls: 1,
    }),
    ageSeconds: 2 * 3600,
    base: events(
      [
        ['user', 'Write a script that drops duplicate rows.'],
        ['command', 'python dedupe.py --dry-run'],
        ['assistant', 'No new records for two hours.'],
      ],
      0,
      2 * HOUR,
    ),
    subEvents: {},
  },
  {
    session: session(7, 'codex', 'cli-tools', 'Add a --json flag', 'done', {
      doing: 'Added --json to the list command',
      elapsed_seconds: 420,
      tool_calls: 9,
    }),
    ageSeconds: 9 * 60,
    base: events(
      [
        ['user', 'Add a `--json` flag to the list command.'],
        ['command', 'cargo build'],
        ['result', 'Finished dev profile'],
        ['diff', '+    #[arg(long)]\n+    json: bool,\n-    // flags', 'src/cli.rs'],
        ['assistant', 'Added `--json` to the list command. Output is one object per line.'],
        ...SHOWCASE,
      ],
      0,
      15 * 60_000,
    ),
    subEvents: {},
  },
  {
    // A long first request with a [tag] and an absolute path, as the list gets them.
    session: session(8, 'antigravity', 'seeagents', 'Make the sidebar easier to read', 'running', {
      model: 'gemini-demo-pro',
      doing: 'Reading Sidebar.tsx',
      elapsed_seconds: 540,
      tool_calls: 12,
      subagents: [
        // Antigravity repeats the session's own request as an agent: left out of the list.
        sub('ag-1', 'agent', 'Make the sidebar easier to read', 'running', 540, 12, 80_000, 'Reading Sidebar.tsx'),
        sub('ag-2', 'browser', 'Take before and after screenshots', 'running', 120, 4, 20_000, 'Opening http://localhost:5174'),
      ],
    }),
    ageSeconds: 3,
    base: events([
      ['user', 'Make the sidebar easier to read'],
      ['assistant', 'Reading Sidebar.tsx and index.css.'],
      ...SHOWCASE,
    ]),
    subEvents: {},
  },
  {
    session: session(9, 'claude', 'seeagents', 'Review how the session list shows each state', 'done', {
      prs: [18, 21, 22, 25, 27, 29, 31, 34].map(demoPr),
      doing: 'Summary written',
      elapsed_seconds: 1300,
      tool_calls: 40,
    }),
    ageSeconds: 30 * 60,
    base: events(
      [
        ['user', 'Review how the session list shows each state'],
        ['assistant', '세션 목록은 폴더별로 묶고 상태를 점 하나로 보여 줍니다.'],
        ...SHOWCASE,
      ],
      0,
      40 * 60_000,
    ),
    subEvents: {},
  },
];

const STARTED = Date.now();

/** All events of a session right now: the base plus however many live events have "happened". */
export function sessionEvents(m: MockSession): ChatEvent[] {
  if (!m.live?.length) return m.base;
  const shown = Math.floor((Date.now() - STARTED) / 5000) % (m.live.length + 4);
  const lastOffset = m.base[m.base.length - 1]?.offset ?? 0;
  return [...m.base, ...events(m.live.slice(0, shown), lastOffset + 512, 0)];
}

export function subagentEvents(m: MockSession, agentId: string): ChatEvent[] | null {
  const list = m.subEvents[agentId];
  return list ? events(list) : null;
}

export function findSession(provider: string, id: string): MockSession | undefined {
  return SESSIONS.find((m) => m.session.provider === provider && m.session.id === id);
}

const boardStartedAt = Date.now();

export function buildBoard(): BoardSnapshot {
  const groups: BoardSnapshot['groups'] = { running: [], needs: [], failed: [], stopped: [], unknown: [], done: [] };
  let totalSubs = 0;
  for (const m of SESSIONS) {
    const all = sessionEvents(m);
    const s: BoardSession = {
      ...m.session,
      events: all.slice(-4).map((e) => ({
        text: e.text.split('\n')[0],
        kind: e.kind === 'diff' ? 'file' : e.kind === 'assistant' || e.kind === 'user' ? 'message' : e.kind,
        file: e.file,
      })),
      started_at: iso(-m.session.elapsed_seconds * 1000),
      updated_at: new Date(m.lastActivityAt ?? boardStartedAt - m.ageSeconds * 1000).toISOString(),
      age_seconds: m.ageSeconds,
      subagent_counts: countStatuses(m.session.subagents),
    };
    totalSubs += s.subagents.length;
    groups[s.status].push(s);
  }
  return {
    generated_at: iso(0),
    counts: countStatuses(SESSIONS.map((m) => m.session)),
    total_sessions: SESSIONS.length,
    total_subagents: totalSubs,
    hidden_done: 3,
    tokens_are_estimates: true,
    writer_detection: { claude_reliable: true, codex_reliable: true, claude_pid_registry: true, note: '' },
    groups,
  };
}

// ───────────────────────── accounts ─────────────────────────

const win = (id: string, label: string, remaining: number, seconds: number, resetsInMs: number): QuotaWindow => ({
  id,
  label,
  remaining_percent: remaining,
  used_percent: 100 - remaining,
  window_seconds: seconds,
  resets_at: iso(resetsInMs),
  extra_note: null,
});

function account(
  n: number,
  provider: ProviderKind,
  provider_name: string,
  label: string,
  plan: string,
  cost: number,
  five: number | null,
  week: number,
  banked: number,
  lastError: string | null = null,
): PublicAccount {
  return {
    id: `demo-account-${n}`,
    provider,
    provider_name,
    source: n === 4 ? 'local_auto' : 'oauth',
    label,
    email: `demo-${n}@example.invalid`,
    plan,
    native_app_note: '',
    task_tags: [],
    billing: {
      renewal_day: 9,
      next_renewal_date: iso(10 * DAY).slice(0, 10),
      monthly_cost: cost,
      currency: 'USD',
      plan_name: plan,
      auto_renew: true,
    },
    next_renewal_iso: iso(10 * DAY),
    renewal_days_left: 10,
    banked_resets: Array.from({ length: banked }, (_, i) => ({
      id: `demo-banked-${n}-${i}`,
      label: 'Banked reset',
      expires_at: iso(6 * DAY),
      source: 'demo',
    })),
    earliest_banked_expiry_hours: banked ? 144 : null,
    // No 5-hour window: plans without one (Codex above $100) only have the weekly limit.
    // Antigravity reports separate model pools (Gemini vs Claude/GPT) instead of a plan-wide limit.
    windows: provider === 'antigravity' ? [
      win(`agy-0-0-gemini-weekly`, 'Gemini Weekly (7d)', week, 7 * 86400, (2 + n) * DAY),
      win(`agy-0-1-gemini-5h`, 'Gemini Session (5h)', five ?? 100, 5 * 3600, (1 + n * 0.7) * HOUR),
      win(`agy-1-0-3p-weekly`, 'Claude/GPT Weekly (7d)', 0, 7 * 86400, 3 * DAY),
    ] : [
      ...(five === null ? [] : [win(`demo-${n}-5h`, '5h', five, 5 * 3600, (1 + n * 0.7) * HOUR)]),
      win(`demo-${n}-week`, 'Weekly', week, 7 * 86400, (2 + n) * DAY),
      ...(provider === "claude" ? [win("seven_day_opus", "Opus Weekly", 23, 7 * 86400, 2 * DAY)] : provider === "codex" ? [win("codex-add-0-s", "Codex Spark Weekly", 44, 7 * 86400, 3 * DAY)] : []),
    ],
    extra_credits_balance: provider === "claude" ? 12.50 : provider === "codex" ? 40 : null,
    token_estimate: {
      tier_label: plan,
      effective_monthly_usd: cost,
      price_inferred: false,
      weekly_capacity_tokens: cost * 1_000_000,
      remaining_weekly_tokens: cost * 10_000 * week,
      banked_reset_tokens: banked * cost * 1_000_000,
      total_available_tokens: cost * 10_000 * week + banked * cost * 1_000_000,
      remaining_weekly_value_usd: (cost / 4) * (week / 100),
      banked_reset_value_usd: (banked * cost) / 4,
      total_available_value_usd: (cost / 4) * (week / 100) + (banked * cost) / 4,
      expiring_banked_7d_count: banked,
      expiring_banked_7d_tokens: banked * cost * 1_000_000,
      expiring_banked_7d_value_usd: (banked * cost) / 4,
      daily_burn_target_usd: cost / 30,
      actual_7d_tokens: null,
      estimation_source: 'tier_baseline',
      burn_pace: null,
    },
    last_synced_at: iso(-2 * 60_000),
    last_error: lastError,
    has_credentials: true,
    enabled: true,
    burn_score: 100 - n * 12,
    burn_reasons: [],
  };
}

const REC_TEXT: Record<string, [string, string, string]> = {
  en: [
    '2 banked resets expire in 6 days. Use this one first.',
    'Plenty of quota left.',
    'The weekly limit may run out first.',
  ],
  ko: [
    '리셋권 2개가 6일 뒤 사라집니다. 먼저 쓰세요.',
    '한도가 넉넉합니다.',
    '주간 한도가 먼저 바닥날 수 있습니다.',
  ],
  ja: [
    '残りの価値が最大で、バンクリセット2個が6日後に失効します。',
    '枠は十分ですが、プランの価値は小さめです。',
    '週間上限が先に尽きる可能性があります。',
  ],
  'zh-CN': ['剩余价值最大，且 2 个储备重置将在 6 天后失效。', '额度充足，但套餐价值较小。', '周额度可能先用完。'],
};

export function buildAccounts(): PublicAccount[] {
  return [
    account(1, 'codex', 'Codex', 'Codex Demo Max', 'Pro Max', 500, null, 71, 2),
    account(2, 'codex', 'Codex', 'Codex Demo', 'Plus', 20, 82, 40, 0),
    account(3, 'claude', 'Claude', 'Claude Demo 5x', 'Max 5x', 100, 18, 64, 0),
    account(4, 'antigravity', 'Antigravity', 'Demo AI Pro', 'AI Pro', 20, 90, 88, 0),
    account(5, 'claude', 'Claude', 'Claude Demo Pro', 'Pro', 20, 3, 12, 0, 'Token expired: sign in again'),
  ].map((a) => ({ ...a, window_paces: a.windows.flatMap((w) => {
    if (w.window_seconds == null || !w.resets_at || w.remaining_percent == null || a.last_error) return [];
    const reset = Date.parse(w.resets_at), start = reset - w.window_seconds * 1000;
    const sampleAt = Math.max(start, Date.now() - 120000);
    const elapsed = Math.max(1, (sampleAt - start) / 3600000);
    const rate = (100 - w.remaining_percent) / elapsed;
    const empty = sampleAt + w.remaining_percent / Math.max(rate, .01) * 3600000;
    return [{ window_id: w.id, label: w.label, kind: w.window_seconds <= 21600 ? "five" as const : "week" as const, remaining_percent: w.remaining_percent, window_seconds: w.window_seconds, started_at: new Date(start).toISOString(), resets_at: w.resets_at, pct_per_hour: rate, even_pct_per_hour: w.remaining_percent / Math.max(1, (reset - sampleAt) / 3600000), empty_at: empty < reset ? new Date(empty).toISOString() : null, status: empty < reset ? "fast" : "on_track", basis: "window" as const, samples: [{ at: new Date(sampleAt).toISOString(), remaining: w.remaining_percent }] }];
  }) }));
}

export function buildDashboard(accounts: PublicAccount[], lang: string): DashboardResponse {
  const text = REC_TEXT[lang] ?? REC_TEXT.en;
  const order = [accounts[0], accounts[3], accounts[1], accounts[2], accounts[4]].filter((a) => a?.enabled && !a.last_error);
  const recommendations: BurnRecommendation[] = order.map((a, i) => ({
    rank: i + 1,
    account_id: a.id,
    provider: a.provider,
    provider_name: a.provider_name,
    label: a.label,
    email: a.email,
    tier_label: a.plan ?? '',
    native_app_note: '',
    task_tags: [],
    score: 90 - i * 20,
    urgency: i === 0 ? 'high' : 'medium',
    headline: text[i] ?? '',
    action_tip: '',
    reasons: [],
    session_remaining: a.windows.length > 1 ? a.windows[0].remaining_percent : null,
    weekly_remaining: a.windows[a.windows.length - 1]?.remaining_percent ?? null,
    remaining_weekly_tokens: a.token_estimate.remaining_weekly_tokens,
    total_available_tokens: a.token_estimate.total_available_tokens,
    remaining_weekly_value_usd: a.token_estimate.remaining_weekly_value_usd,
    total_available_value_usd: a.token_estimate.total_available_value_usd,
    banked_count: a.banked_resets.length,
    earliest_banked_expiry_hours: a.earliest_banked_expiry_hours,
    renewal_days_left: a.renewal_days_left,
  }));
  const timeline = accounts.flatMap((a, i) => {
    const out: DashboardResponse['timeline'] = [
      {
        id: `demo-tl-week-${a.id}`,
        kind: 'weekly_reset',
        at: a.windows[a.windows.length - 1]?.resets_at ?? iso(DAY),
        days_from_now: 3 + i,
        provider: a.provider,
        account_id: a.id,
        account_label: a.label,
        title: '',
        detail: '',
        urgent: false,
      },
    ];
    if (a.banked_resets.length) {
      out.push({
        id: `demo-tl-bank-${a.id}`,
        kind: 'banked_expiry',
        at: iso(6 * DAY),
        days_from_now: 6,
        provider: a.provider,
        account_id: a.id,
        account_label: a.label,
        title: '',
        detail: '',
        urgent: true,
      });
    }
    return out;
  });
  timeline.push({
    id: 'demo-tl-renewal',
    kind: 'renewal',
    at: iso(10 * DAY),
    days_from_now: 10,
    provider: 'claude',
    account_id: accounts[2]?.id ?? null,
    account_label: accounts[2]?.label ?? '',
    title: '',
    detail: '',
    urgent: false,
  });
  timeline.sort((a, b) => a.at.localeCompare(b.at));
  return {
    generated_at: iso(0),
    summary: {
      total_accounts: accounts.length,
      total_banked_resets: 2,
      expiring_banked_resets_72h: 0,
      expiring_banked_resets_7d: 2,
      upcoming_renewals_7d: 0,
      total_remaining_tokens: 0,
      total_banked_tokens: 0,
      total_available_tokens: 0,
      total_remaining_weekly_value_usd: 0,
      total_available_value_usd: 0,
      monthly_cost_krw: 0,
      monthly_cost_usd: 820,
    },
    recommendations,
    timeline,
    accounts,
    news: {
      fetched_at: iso(-20 * 60_000),
      codex_forecast: {
        updated_at: iso(-HOUR),
        prob_24h: 22,
        prob_48h: 41,
        last_reset_at: iso(-5 * DAY),
        age_days: 5,
        recent_median_days: 7,
        accelerating: false,
        state: null,
        time_window_label: null,
        context_summary: null,
        official_signal: null,
      },
      feed_items: [
        {
          id: 'demo-news-1',
          source: 'demo',
          provider: 'codex',
          author: 'demo-feed',
          title: 'Demo: weekly limits reset early for some plans',
          text: '',
          url: null,
          published_at: iso(-3 * HOUR),
          kind: 'community',
          is_reset_signal: true,
        },
        {
          id: 'demo-news-2',
          source: 'demo',
          provider: 'claude',
          author: 'demo-feed',
          title: 'Demo: usage page now shows the 5-hour window',
          text: '',
          url: null,
          published_at: iso(-26 * HOUR),
          kind: 'official',
          is_reset_signal: false,
        },
      ],
      fetch_error: null,
    },
    promo_events: [],
    notifications: {
      enabled: true,
      banked_expiry_24h: true,
      renewal_d3: true,
      codex_reset_signal: true,
      session_recovery: true,
    },
  };
}

export const META: Meta = {
  version: '1.4.1-demo',
  platform: 'windows',
  locale: typeof navigator === 'undefined' ? 'en' : navigator.language,
  dataDir: '/demo/data/SeeAgents',
  installed: typeof location !== 'undefined' && location.search.includes('nocli') ? [] : ['claude', 'codex', 'antigravity'],
};
