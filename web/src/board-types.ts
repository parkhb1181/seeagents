// SeeAgents board (src/board/mod.rs), settings and meta (docs/DESIGN.md §6).

export type AgentStatus = 'running' | 'needs' | 'failed' | 'stopped' | 'done';
export type BoardProvider = 'claude' | 'codex';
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

export interface ChatEvent {
  offset: number;
  index: number;
  kind: 'user' | 'assistant' | 'command' | 'result' | 'diff' | string;
  text: string;
  file: string;
  failed: boolean;
  timestamp: string;
}

export interface StatusCounts {
  running: number;
  needs: number;
  failed: number;
  stopped: number;
  done: number;
}

export interface SubagentSummary {
  agent_id: string;
  agent_type: string;
  description: string;
  status: AgentStatus;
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
  writer: WriterState;
  reported_status: string | null;
  doing: string;
  events: EventLine[];
  started_at: string | null;
  updated_at: string;
  age_seconds: number;
  elapsed_seconds: number;
  tool_calls: number;
  tokens: TokenUsage;
  own_tokens: TokenUsage;
  subagents: SubagentSummary[];
  subagent_counts: StatusCounts;
  orphan_subagent: boolean;
  /** Additive, optional: true when the runner of this app is the writer. */
  managed?: boolean;
  /** Additive, optional: "terminal" | "desktop" | free-form name of the external writer. */
  writer_app?: string | null;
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

export interface LayoutState {
  view: 'split' | 'single';
  panes: PaneRef[];
  focus: number;
  sidebarOpen: boolean;
}

export type QuotaRefresh = 'adaptive' | 60 | 120 | 300 | 900 | 1800;

export interface Settings {
  language: LangSetting;
  theme: ThemeSetting;
  launchAtLogin: boolean;
  defaultView: 'split' | 'single' | 'accounts';
  trayIcon: 'faceAndPercent' | 'face' | 'percent';
  clock: '24h' | '12h';
  providers: { codex: boolean; claude: boolean; antigravity: boolean };
  credentialVault: boolean;
  sessions: {
    extraClaudeRoots: string[];
    extraCodexRoots: string[];
    claudePath: string | null;
    codexPath: string | null;
    staleMinutes: number;
    doneHideMinutes: number;
    boardHours: number;
    processProbe: boolean;
    restoreLayout: boolean;
  };
  layout: LayoutState;
  notifications: {
    needsInput: boolean;
    failed: boolean;
    done: boolean;
    limitLow: boolean;
    bankedExpiry: boolean;
    quietHours: { enabled: boolean; start: string; end: string };
  };
  refresh: { quota: QuotaRefresh };
  privacy: { mask: boolean; redactSecrets: boolean; telemetry: boolean };
  updates: { auto: boolean; channel: 'stable' | 'preview' };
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
}

export interface FocusResp {
  ok: boolean;
  method: string;
}
