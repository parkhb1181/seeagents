import type { Settings } from '../types';

/** Client-side defaults, used until `/api/settings` answers (and as the base for a partial answer). */
export const DEFAULT_SETTINGS: Settings = {
  language: 'system',
  theme: 'system',
  launchAtLogin: false,
  defaultView: 'split',
  trayIcon: 'faceAndPercent',
  clock: '24h',
  providers: { codex: true, claude: true, antigravity: true },
  credentialVault: true,
  autoDelegate: true,
  phoneApprovals: false,
  phoneNotify: { needs: true, approvals: true, failed: true, done: false, whenActive: false },
  sessions: {
    extraClaudeRoots: [],
    extraCodexRoots: [],
    claudePath: null,
    codexPath: null,
    staleMinutes: 30,
    doneHideMinutes: 30,
    boardHours: 24,
    processProbe: true,
    restoreLayout: true,
  },
  layout: { view: 'split', panes: [], focus: 0, sidebarOpen: true },
  notifications: {
    needsInput: true,
    failed: true,
    done: true,
    limitLow: true,
    bankedExpiry: true,
    quietHours: { enabled: false, start: '22:00', end: '08:00' },
  },
  refresh: { quota: 'adaptive' },
  privacy: { mask: false, redactSecrets: true, telemetry: false },
  updates: { auto: true, channel: 'stable' },
};
