import type { TFn, TKey } from '../i18n';
import type { BoardProvider } from '../types';
import { phoneMode, phoneStorageKey } from './phone';

/** How much an option lets the agent do without asking. */
export type PermLevel = 'safe' | 'caution' | 'danger';

export interface PermOption {
  id: string;
  /** English name from the server; a translation wins when there is one. */
  label: string;
  description: string;
  level: PermLevel;
}

export interface PermAxis {
  id: string;
  label: string;
  /** What runs when nothing is picked; null: the CLI's own configuration. */
  default: string | null;
  options: PermOption[];
}

/** `GET /api/permission-modes`: every mode each CLI offers. */
export interface PermCatalog {
  claude: PermAxis[];
  codex: PermAxis[];
  antigravity: PermAxis[];
}

/** Axis id → option id. An axis left out runs as the CLI does without a choice. */
export type PermPicks = Record<string, string>;

/** `GET`/`POST /api/sessions/{provider}/{id}/permission-mode`. */
/** What a draft starts with: its own picks, or those an earlier version left in it. */
export interface DraftPicks { picked?: PermPicks; inherited?: PermPicks }

export interface PermState {
  picks: PermPicks;
  /** After a change: switched at once, or with the next message. */
  applies?: 'now' | 'next_turn';
}

/** The option in effect on an axis: the pick, else the axis default (null: CLI config). */
export function currentOption(axis: PermAxis, picks: PermPicks): string | null {
  const picked = picks[axis.id];
  if (picked && axis.options.some((o) => o.id === picked)) return picked;
  return axis.default;
}

/** Picks with `axis` set to `option`; the same object when nothing changes. */
export function withPick(picks: PermPicks, axis: string, option: string): PermPicks {
  return picks[axis] === option ? picks : { ...picks, [axis]: option };
}

/** Keep only supported explicit picks. Untouched axes still defer to the CLI
 * as before; a remembered choice takes precedence for that axis. */
export function newSessionPicks(axes: PermAxis[], remembered: PermPicks): PermPicks {
  return Object.fromEntries(axes.flatMap(axis => {
    const value = remembered[axis.id];
    return axis.options.some(o => o.id === value) ? [[axis.id, value]] : [];
  }));
}

/** An option that lets the agent do anything without asking holds for the session it was
 * picked in; a later session in another project never starts with it by itself. */
export function isDangerous(axes: PermAxis[], axis: string, option: string | undefined): boolean {
  return axes.find(a => a.id === axis)?.options.find(o => o.id === option)?.level === 'danger';
}

/** The options offered here. A phone never switches a session to a dangerous one (the
 * computer refuses it too), but still shows the one in effect. */
export function offeredOptions(axis: PermAxis, current: string | null): PermOption[] {
  return phoneMode() ? axis.options.filter(o => o.level !== 'danger' || o.id === current) : axis.options;
}

/** The axes of a session started from this phone. The computer never leaves one of them to
 * the CLI's own configuration there, so the choice shown is what it runs with. */
export function phoneAxes(axes: PermAxis[]): PermAxis[] {
  return axes.map(axis => axis.default === null && axis.options.some(o => o.id === 'workspace-write') ? { ...axis, default: 'workspace-write' } : axis);
}

/** The remembered picks a new session starts with. */
export function rememberedPicks(axes: PermAxis[], remembered: PermPicks): PermPicks {
  return Object.fromEntries(Object.entries(newSessionPicks(axes, remembered))
    .filter(([axis, option]) => !isDangerous(axes, axis, option)));
}

function preferenceKey(provider: BoardProvider): string {
  return phoneStorageKey(`seeagents.newSession.permission.${provider}`);
}

/** Only the browser's own preferences, scoped to the provider and paired host.
 * The server catalog filters stale or unknown options before they can be sent. */
export function readPermissionPreference(provider: BoardProvider): PermPicks {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(preferenceKey(provider)) ?? '{}');
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
    return Object.fromEntries(Object.entries(raw).filter(([, value]) => typeof value === 'string'));
  } catch {
    return {};
  }
}

export function rememberPermissionPick(provider: BoardProvider, axis: string, option: string): void {
  try {
    const next = withPick(readPermissionPreference(provider), axis, option);
    localStorage.setItem(preferenceKey(provider), JSON.stringify(next));
  } catch { /* storage is optional; the current draft still has its choice */ }
}

function translated(t: TFn, key: string, fallback: string): string {
  const text = t(key as TKey);
  return text === key ? fallback : text;
}

export function optionLabel(t: TFn, provider: string, o: PermOption): string {
  return translated(t, `perm.opt.${provider}.${o.id}`, o.label);
}

export function optionDescription(t: TFn, provider: string, o: PermOption): string {
  return translated(t, `perm.desc.${provider}.${o.id}`, o.description);
}

export function axisLabel(t: TFn, provider: string, a: PermAxis): string {
  return translated(t, `perm.axis.${provider}.${a.id}`, a.label);
}

/** Tooltip: the description, and a plain warning for a dangerous option. */
export function optionTitle(t: TFn, provider: string, o: PermOption): string {
  const desc = optionDescription(t, provider, o);
  return o.level === 'danger' ? `${t('perm.dangerPrefix')} ${desc}` : desc;
}
