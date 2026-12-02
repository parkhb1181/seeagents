import type { TFn, TKey } from '../i18n';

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
