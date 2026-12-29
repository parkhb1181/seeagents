// SeeAgents board (src/board/mod.rs), settings and meta (docs/DESIGN.md §6).

export type AgentStatus = 'running' | 'needs' | 'failed' | 'stopped' | 'unknown' | 'done';
export type BoardProvider = 'claude' | 'codex' | 'antigravity';
export type WriterState = 'alive' | 'absent' | 'unknown';

export interface TokenUsage {
  input: number;
  output: number;
  cache_creation: number;
  cache_read: number;
  total: number;
  requests: number;
  estimated: boolean;
}

export interface EventLine {
  text: string;
  kind: 'message' | 'command' | 'result' | 'file' | 'add' | 'remove' | string;
  file: string;
}

/** One step of the list an agent keeps while it works (`src/board/plan.rs`). */
export interface PlanStep { id?: string; text: string; status: 'pending' | 'running' | 'done' }
export type PlanChange =
  | { op: 'set'; steps: PlanStep[] }
  | { op: 'add'; step: PlanStep }
  | { op: 'update'; id: string; text?: string; status?: PlanStep['status'] | 'removed' }
  | { op: 'advance' }
  | { op: 'mark'; done: number[]; start?: number };

export interface ChatEvent {
  offset: number;
  index: number;
  kind: 'user' | 'assistant' | 'command' | 'result' | 'diff' | string;
  text: string;
  file: string;
  failed: boolean;
  timestamp: string;
  /** True when the server returned only the start of the event. */
  truncated?: boolean;
  body_hash?: string;
  turn_id?: string;
  message_id?: string;
  step_index?: number;
  tool_use_id?: string;
  /** Structured web call/update; query or URL is carried in text. */
  web?: { kind: 'search' | 'fetch'; status: 'running' | 'done' | 'failed'; part?: number };
  /** A `plan` event: how the agent's step list changed. */
  plan?: PlanChange;
  /** What the agent says a command does. */
  note?: string;
  /** A prompt sent while the agent was at work. */
  mid_turn?: boolean;
}

export interface StatusCounts {
  running: number;
  needs: number;
  failed: number;
  stopped: number;
  unknown?: number;
  done: number;
}

export interface SubagentSummary {
  agent_id: string;
  agent_type: string;
  description: string;
  status: AgentStatus;
  actively_running?: boolean;
  finished: boolean;
  depth: number;
  parent_agent_id: string | null;
  model: string | null;
  started_at: string | null;
  updated_at: string;
  elapsed_seconds: number;
  tool_calls: number;
  tokens: TokenUsage;
  now_doing: string;
  researching?: boolean;
}

export interface NeedsInfo {
  source: 'registry' | 'approval_event' | 'heuristic' | 'question_event' | 'owned';
  kind: 'permission' | 'question' | 'unknown';
  tool: string | null;
  command: string | null;
}

export interface BoardSession {
  id: string;
  provider: BoardProvider;
  title: string;
  project: string | null;
  cwd: string | null;
  model: string | null;
  effort: string | null;
  status: AgentStatus;
  root_status?: AgentStatus;
  /** Strict activity signal (excludes the server's running-status grace period). */
  actively_running?: boolean;
  needs?: NeedsInfo | null;
  writer: WriterState;
  reported_status: string | null;
  doing: string;
  /** Working and the call in flight looks something up. */
  researching?: boolean;
  events: EventLine[];
  started_at: string | null;
  updated_at: string;
  age_seconds: number;
  elapsed_seconds: number;
  tool_calls: number;
  tokens: TokenUsage;
  own_tokens: TokenUsage;
  /** How full the context window is now (latest request), when the log says. */
  context?: { used: number; window: number } | null;
  subagents: SubagentSummary[];
  subagent_counts: StatusCounts;
  orphan_subagent: boolean;
  /** Set for a phone: the work screen of the desktop does not list it. */
  unlisted?: boolean;
  non_interactive?: boolean;
  /** Stopped on a usage limit (`reset_at` when the error said). */
  limit?: { reset_at: string | null };
  /** Additive, optional: true when the runner of this app is the writer. */
  managed?: boolean;
  /** Additive, optional: "terminal" | "desktop" | free-form name of the external writer. */
  writer_app?: string | null;
  queue_unavailable?: boolean;
  /** Addresses of the pull requests it opened, oldest first. */
  prs?: string[];
}

/** What GitHub says about one of them. Without `state`: it could not be asked. */
export interface PullRequestSummary {
  url: string;
  title?: string;
  state?: 'open' | 'draft' | 'merged' | 'closed';
  additions?: number;
  deletions?: number;
}

export interface BoardSnapshot {
  generated_at: string;
  counts: StatusCounts;
  total_sessions: number;
  total_subagents: number;
  hidden_done: number;
  tokens_are_estimates: boolean;
  writer_detection: {
    claude_reliable: boolean;
    codex_reliable: boolean;
    claude_pid_registry: boolean;
    note: string;
  };
  groups: Record<AgentStatus, BoardSession[]>;
}

export interface SubagentDetail {
  provider: BoardProvider;
  session_id: string;
  agent_id: string;
  summary: SubagentSummary | null;
  events: ChatEvent[];
  has_older: boolean;
}

/** One page (at most 400) of the events of a session, newest page by default. */
export interface SessionEvents {
  events: ChatEvent[];
  has_older: boolean;
  /** Server cursor even when the scanned page contains no visible events. */
  next_before?: number | null;
  /** Step-list changes and prompts (no text) above this page. */
  plan_marks?: ChatEvent[];
  /** True when the runner of this app currently owns the session. */
  active_run?: boolean;
  /** True when built from the legacy message-only route. */
  partial?: boolean;
}

export type LangSetting = 'system' | 'ko' | 'en' | 'ja' | 'zh-CN';
export type ThemeSetting = 'system' | 'light' | 'dark';

export interface PaneRef {
  provider: BoardProvider;
  id: string;
}

/** A terminal tab of its own: `id` = `term-…`, `cwd` = its folder. */
export interface TerminalRef {
  provider: 'terminal';
  id: string;
  cwd: string;
}

/** What a pane (tab) of the workspace shows: a session or a terminal. */
export type LayoutPane = PaneRef | TerminalRef;

export interface LayoutState {
  view: 'split' | 'single';
  panes: LayoutPane[];
  focus: number;
  sidebarOpen: boolean;
  /** Column width weights (one per column, adding up to 10000). Absent: equal widths. */
  sizes?: number[];
  /** Panes per column, left to right (panes are listed column by column). Absent: one each. */
  rows?: number[];
  /** Height weights, one per pane, adding up to 10000 within each column. Absent: equal. */
  heights?: number[];
}

export type QuotaRefresh = 'adaptive' | 60 | 120 | 300 | 900 | 1800;

export interface PriceOverride { model: string; input: number; output: number; cacheWrite?: number | null; cacheRead?: number | null; }

export interface Settings {
  prices: PriceOverride[];
  /** `provider:id` of the sessions a phone may see in local session mode (`/phone`). */
  phoneSessions: string[];
  language: LangSetting;
  theme: ThemeSetting;
  launchAtLogin: boolean;
  defaultView: 'split' | 'single' | 'accounts';
  sendKey: 'enter' | 'shiftEnter' | 'modEnter';
  trayIcon: 'faceAndPercent' | 'face' | 'percent';
  clock: '24h' | '12h';
  providers: { codex: boolean; claude: boolean; antigravity: boolean };
  credentialVault: boolean;
  /** Ask paired phones about Claude Code permission prompts while you are away. */
  phoneApprovals: boolean;
  phoneNotify: { needs: boolean; approvals: boolean; failed: boolean; done: boolean; whenActive: boolean; quietHours: boolean; mutedProjects: string[] };
  externalNotify: { kind: 'off' | 'ntfy' | 'webhook'; url: string };
  /** Let Claude Code and Codex hand work to each other (installs the delegate skill). */
  autoDelegate: boolean;
  newSessionDefault?: { provider: BoardProvider; model?: string; effort?: string; fast?: string };
  agentLimit?: number | null;
  delegateModel?: string;
  delegateEffort?: string;
  delegateFast?: string;
  /** Per-session choices made in this app (`provider:id` → meta). Only kept here, never written to transcripts. */
  sessionMeta?: Record<string, SessionMeta>;
  /** Full folder key → time pinned, for a stable sidebar order across board refreshes. */
  sidebarHideAgentRuns?: boolean;
  sidebarOthersCollapsed?: boolean;
  pinGroups?: Record<string, { name: string; collapsed?: boolean } | null>;
  pinnedFolders?: Record<string, number | null>;
  sidebarFolders?: Record<string, 'hidden' | 'archived' | null>;
  /** Finishes before this time count as already seen (set on first run, so old sessions start grey). */
  seenBaseline?: string;
  sessions: {
    extraClaudeRoots: string[];
    extraCodexRoots: string[];
    claudePath: string | null;
    codexPath: string | null;
    staleMinutes: number;
    doneHideMinutes: number;
    boardHours: number;
    processProbe: boolean;
    keepAwake: boolean;
    ownedIdleMinutes?: number;
    autoCompact?: boolean;
    compactIdleMinutes?: number;
    compactMinTokens?: number;
    /** Continue a limited session on the next ready account by itself. */
    autoContinueOtherAccount?: boolean;
    /** Offer a likely next message after a Claude turn. */
    promptSuggestions?: boolean;
    restoreLayout: boolean;
  };
  layout: LayoutState;
  notifications: {
    needsInput: boolean;
    failed: boolean;
    done: boolean;
    limitLow: boolean;
    limitLowLevels: number[];
    bankedExpiry: boolean;
    renewal: boolean;
    codexForecast: boolean;
    resetCountdown: boolean;
    quotaEvaporation: boolean;
    quietHours: { enabled: boolean; start: string; end: string };
  };
  refresh: { quota: QuotaRefresh };
  privacy: { localSessionsOnly: boolean; artifactsLocal?: boolean; mask: boolean; redactSecrets: boolean; resetNews: boolean; telemetry: boolean };
  updates: { auto: boolean; channel: 'stable' | 'preview' };
  /** Features still being tried out. `phone: null` = never chosen, so off. */
  labs: { phone: boolean | null };
}

export type DeepPartial<T> = T extends unknown[]
  ? T
  : T extends object
    ? { [K in keyof T]?: DeepPartial<T[K]> }
    : T;

export interface Meta {
  version: string;
  platform: 'windows' | 'macos' | 'linux';
  locale: string;
  dataDir: string;
  /** When a damaged chat recovery file was replaced (Unix milliseconds). */
  recoveryRenewed?: number | null;
  /** The agents whose command was found on this computer. */
  installed?: BoardProvider[] | null;
  /** The commands whose path in Settings is no longer there; the installed ones are used. */
  cliPathsMissing?: string[];
}

export interface FocusResp {
  ok: boolean;
  method: string;
}

/** `GET /api/history`: a past session found on this computer (any age). */
export interface HistoryItem {
  provider: BoardProvider;
  id: string;
  title: string;
  cwd: string;
  folder: string | null;
  updated_at: string;
}

export interface HistoryPage {
  items: HistoryItem[];
  total: number;
}

/** What the user set on a session in SeeAgents (right-click menu). */
export interface SessionMeta {
  agentLimit?: number | null;
  delegateModel?: string;
  delegateEffort?: string;
  delegateFast?: string;
  /** Stable transcript event keys; null removes just that chapter on the server. */
  chapters?: Record<string, string | null>;
  /** Name shown instead of the first request. Empty = none. */
  title?: string;
  pinned?: boolean;
  /** Place among the pinned sessions (smaller first); unset ones follow by urgency. */
  pinOrder?: number;
  pinGroup?: string;
  unread?: boolean;
  archived?: boolean;
  /** Last observed transcript activity at archive time; newer writes restore the session. */
  archiveUpdatedAt?: string;
  /** Fallback label when a session is outside the current board (e.g. on a phone). */
  archiveTitle?: string;
  archiveFolder?: string;
  archiveStatus?: AgentStatus | '';
  /** Manual or activity-driven restore time, for the recent board's age cutoff. */
  archiveRestoredAt?: string;
  /** When the user last looked at it (RFC 3339). A finish after this shows blue. */
  seenAt?: string;
  /** Pull requests opened from Review: the session's own log does not know them. */
  prs?: Record<string, boolean>;
  /** Model and effort chosen in the composer for the next messages. */
  model?: string;
  effort?: string;
  /** Fast mode tier id (Claude `fast`, Codex `priority` / `ultrafast`); empty = off. */
  fast?: string;
}

export interface FastTier {
  id: string;
  name: string;
  description: string;
}
export interface ModelChoice {
  id: string;
  label: string;
  efforts: string[];
  fast: FastTier[];
}
export interface ProviderModels {
  models: ModelChoice[];
  efforts: string[];
  fast: FastTier[];
  default_model: string | null;
  default_effort: string | null;
}
export interface ModelsResp {
  claude: ProviderModels;
  codex: ProviderModels;
  /** Absent from older servers. */
  antigravity?: ProviderModels;
}
/** `GET /api/commands`: what `/` offers in the composer. */
export interface SlashCommand {
  name: string;
  description: string;
  kind: 'app' | 'command' | 'skill' | 'prompt' | 'native';
  scope: 'app' | 'user' | 'project' | 'session' | 'cli';
  insert: string;
}
/** `POST /api/sessions/shell`: the composer's `!command` mode. */
export interface ShellResp {
  exit_code: number | null;
  stdout: string;
  stderr: string;
  truncated: boolean;
  timed_out: boolean;
  cwd: string;
}

/** A permission request waiting for an answer (`GET /api/approvals`). */
export interface Approval {
  id: string;
  /** `hook`: Claude Code's approval hook. `owned`: a session SeeAgents runs (answered in its pane). */
  source?: 'hook' | 'owned';
  provider: string;
  session_id: string;
  tool: string;
  detail: string;
  project: string | null;
  created_at: string;
  /** Present when an agent asks a multiple-choice question (`AskUserQuestion`). */
  questions?: ApprovalQuestion[];
  /** Provider explicitly offers session-scoped approval. */
  allow_always?: boolean;
  /** `detail` is only the beginning: it cannot be allowed from here. */
  truncated?: boolean;
}

export interface ApprovalQuestion {
  question: string;
  header: string;
  options: { label: string; description: string }[];
  multiSelect: boolean;
  /** Typed answers are taken too. */
  other?: boolean;
}

/** `GET /api/sessions/{provider}/{id}/git` */
/** What a push would send, and where (`GET …/git/push`). */
export interface PushTarget {
  branch: string;
  commit: string;
  remote: string;
  url: string;
  /** `refs/heads/…` on the remote. */
  target: string;
}

export interface GitStatus {
  branch: string | null;
  ahead: number;
  behind: number;
  gh: boolean;
  pr: {
    number: number;
    title: string;
    state: string;
    url: string;
    checks: { name: string; bucket: string; link: string; run_id: string | null }[];
    /** Merged or closed, and the branch has commits that are not in it. */
    new_commits?: boolean;
  } | null;
}

/** `GET /api/sessions/{provider}/{id}/diff` */
export interface ReviewResp {
  branch: string;
  commit: string;
  cwd: string;
  repo: boolean;
  diff: string;
  truncated: boolean;
  /** Changed paths and where each change is (index / work tree). */
  files?: GitFileState[];
  /** How many changed paths are left out of `files` because they look like a secret. */
  hidden?: number;
}

/** One changed path (`git status` letters; `' '` when that side has nothing). */
export interface GitFileState {
  path: string;
  staged: string;
  unstaged: string;
  untracked: boolean;
  /** Another value once the file is saved again; given back with a discard. */
  stamp?: string;
}

export type ReviewArea = 'all' | 'unstaged' | 'staged';
export type GitAction = 'stage' | 'unstage' | 'discard';

/** `GET /api/sessions/{provider}/{id}/git/pr-comments` */
export interface PrComment {
  kind: 'review' | 'inline' | 'comment' | string;
  author: string;
  body: string;
  path: string | null;
  line: number | null;
  url: string;
  at: string;
  state: string | null;
}

/** `GET /api/usage?days=`: tokens per day, model and project from local logs. */
export interface UsageRow {
  day: string;
  provider: BoardProvider;
  model: string;
  project: string;
  input: number;
  output: number;
  cache_write: number;
  cache_read: number;
  /** API-equivalent USD, null when unknown. */
  cost: number | null;
  price_source?: "list" | "estimate" | "custom" | null;
}

/** `GET /api/ports`: a TCP port listening on this computer. */
export interface Listening {
  port: number;
  pid: number;
  command: string;
  cwd: string;
  local_only: boolean;
}

/** `GET /api/notices`: what phones were told about (to list missed notifications). */
export interface Notice {
  seq: number;
  at: string;
  kind: 'needs' | 'approval' | 'failed' | 'done';
  key: string | null;
  project: string | null;
  title: string;
}
export interface NoticesPage {
  notices: Notice[];
  last: number;
}

/** One message of a session, by its key (`offset:index`) in the transcript. */
export interface MessageTarget {
  /** `provider:id` */
  session: string;
  message: string;
}

/** `GET /api/search`: sessions whose messages contain every word of the query. */
export interface SearchHit {
  provider: BoardProvider;
  id: string;
  title: string;
  cwd: string;
  updated_at: string;
  role: 'user' | 'assistant';
  snippet: string;
  matches: number;
  /** The first of them by its key (`offset:index`) in the transcript, when it is known. */
  message?: string;
}
export interface SearchPage {
  hits: SearchHit[];
  partial: boolean;
  /** More sessions match than were asked for. */
  more?: boolean;
  indexing?: boolean;
}

/** `GET /api/artifacts`: a file an agent wrote recently. */
export interface Artifact {
  path: string;
  name: string;
  action: 'created' | 'edited' | 'deleted';
  exists: boolean;
  provider: BoardProvider;
  session_id: string;
  session_title: string;
  cwd: string;
  at: string;
}
/** `GET /api/artifacts?page=true` */
export interface ArtifactPage {
  items: Artifact[];
  /** Matching files before the limit. */
  total: number;
  /** Older session records were left out. */
  partial: boolean;
}

/** `GET /api/extensions`: a skill or plugin installed for an agent. */
export interface Extension {
  agent: 'claude' | 'codex' | 'antigravity';
  kind: 'skill' | 'plugin';
  name: string;
  description: string;
  path: string;
  enabled: boolean;
  ours: boolean;
}

/** When a scheduled session runs (local times). */
export type ScheduleWhen =
  | { kind: 'once'; at: string }
  | { kind: 'daily'; time: string }
  | { kind: 'weekly'; days: number[]; time: string }
  | { kind: 'interval'; hours: number };

export interface ScheduleInput {
  name: string;
  provider: BoardProvider;
  cwd: string;
  prompt: string;
  model?: string | null;
  effort?: string | null;
  /** Speed tier. */
  fast?: string | null;
  when: ScheduleWhen;
  enabled: boolean;
  /** Continue this session instead of starting a new one. */
  resume?: { session_id: string } | null;
}

/** `GET /api/schedules` */
export interface Schedule extends ScheduleInput {
  id: string;
  created_at: string;
  claimed_at?: string;
  last_run: string | null;
  last_error: string | null;
  failed_at?: string;
  runs: number;
  next_run: string | null;
}
