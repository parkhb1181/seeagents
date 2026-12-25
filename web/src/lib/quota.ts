import type { PublicAccount, QuotaWindow } from '../types';

/** An account's limits as far as they are known now: when the last check failed, one that
 *  has reset since its reading says nothing, as in the advisor and the menu bar. */
export function currentWindows(a: Pick<PublicAccount, 'windows' | 'last_error'>, now = Date.now()): QuotaWindow[] {
  if (!a.last_error) return a.windows;
  return a.windows.map((w) => w.resets_at && Date.parse(w.resets_at) <= now
    ? { ...w, remaining_percent: null, used_percent: null, resets_at: null }
    : w);
}

/** Paid-credit balances are not a plan limit: they never bind and have no reset. */
const CREDIT_WINDOW = /^claude-extra-usage$|^extra usage\b/i;

export function isCreditWindow(w: Pick<QuotaWindow, 'id' | 'label'>): boolean {
  return CREDIT_WINDOW.test(w.id) || CREDIT_WINDOW.test(w.label);
}

/** Share of a limit still left, 0–100, or null when the provider did not report it. */
export function percentLeft(w: Pick<QuotaWindow, 'remaining_percent'> | null | undefined): number | null {
  const left = w?.remaining_percent;
  if (left == null || Number.isNaN(left)) return null;
  return Math.max(0, Math.min(100, left));
}

/** A limit for the whole plan ("Session (5h)", "Weekly (7d)"), not one scoped to a model. */
export function isOverallWindow(w: Pick<QuotaWindow, 'id' | 'label'>): boolean {
  if (isCreditWindow(w)) return false;
  if (w.id === 'five_hour' || w.id === 'seven_day') return true;
  const label = w.label.trim().replace(/\s*\((?:5h|7d)\)$/i, '');
  return /^(?:session|5h|five[ _-]?hour|weekly|week|7d|seven[ _-]?day)$/i.test(label);
}

/**
 * The pool a limit belongs to. Plan-wide limits ("Session (5h)", "Weekly (7d)") share the
 * pool `''`; a model-scoped one ("Opus Weekly", "Codex Spark Session", "Gemini Weekly (7d)",
 * "Claude/GPT Session (5h)") belongs to its model ("opus", "gemini", "claude/gpt"); a bare
 * model id ("gemini-3-pro") is a pool of its own. Credit balances belong to none (null).
 */
/** A limit scoped to a model by its label: "Opus Weekly", "Gemini Session (5h)". */
export function isScopedWindow(w: Pick<QuotaWindow, 'id' | 'label'>): boolean {
  return !isCreditWindow(w) && !isOverallWindow(w) && SCOPED.test(w.label.trim().replace(/\s*\((?:5h|7d)\)$/i, ''));
}

const SCOPED = /^(.+?)\s+(?:session|weekly)$/i;

export function poolKey(w: Pick<QuotaWindow, 'id' | 'label'>): string | null {
  if (isCreditWindow(w)) return null;
  if (isOverallWindow(w)) return '';
  const label = w.label.trim().replace(/\s*\((?:5h|7d)\)$/i, '');
  const scoped = label.match(SCOPED);
  return (scoped ? scoped[1] : label).toLowerCase();
}

export interface QuotaPool {
  key: string;
  /** Limits of the pool that have a reading. */
  windows: QuotaWindow[];
  /** The limit of the pool with the least left: the pool is as usable as this one. */
  binding: QuotaWindow;
}

/** Limits with a reading grouped by pool, in the order the provider reported them. */
export function quotaPools(windows: QuotaWindow[]): QuotaPool[] {
  const pools = new Map<string, QuotaWindow[]>();
  for (const w of windows) {
    const key = poolKey(w);
    if (key === null || percentLeft(w) === null) continue;
    pools.set(key, [...(pools.get(key) ?? []), w]);
  }
  return [...pools].map(([key, ws]) => ({ key, windows: ws, binding: leastLeft(ws) as QuotaWindow }));
}

/** Below this share left a limit reads "0%": nothing can run on it until it resets. */
const EXHAUSTED_BELOW = 0.5;

export function isExhausted(w: QuotaWindow): boolean {
  const left = percentLeft(w);
  return left !== null && left < EXHAUSTED_BELOW;
}

export interface AccountHeadline {
  /** The limit the ring shows, or null when nothing has a reading. */
  win: QuotaWindow | null;
  /**
   * False: `win` is the plan-wide limit that binds first (every model counts against it).
   * True: the account has only separate model pools (Antigravity's Gemini and Claude/GPT),
   * and `win` is the binding limit of the pool with the most left.
   */
  pooled: boolean;
  /** Binding limits of other pools that are used up, shown as warnings next to the ring. */
  exhausted: QuotaWindow[];
}

/**
 * What one number for an account should say.
 *
 * - With a plan-wide limit (Claude, Codex), the ring shows the plan-wide limit with the least
 *   left: it caps every model, so a model limit ("Opus", "Fable", "Codex Spark") never
 *   replaces it, but a used-up model limit is listed in `exhausted`.
 * - Without one (Antigravity: Gemini vs Claude/GPT pools, or bare per-model buckets), the
 *   pools are independent, so the ring shows the best usable pool — the pool whose own
 *   binding limit has the most left — and every other used-up pool goes to `exhausted`.
 *   The account reads 0% only when every pool is used up.
 *
 * Ties go to the limit that resets later. Credit balances and limits without a reading are
 * skipped.
 */
export function accountHeadline(windows: QuotaWindow[]): AccountHeadline {
  const pools = quotaPools(windows);
  const plan = pools.find((p) => p.key === '');
  let win: QuotaWindow | null = null;
  if (plan) win = plan.binding;
  else {
    let bestLeft = -Infinity;
    for (const p of pools) {
      const left = percentLeft(p.binding) as number;
      if (left > bestLeft || (left === bestLeft && win && resetMs(p.binding) > resetMs(win))) {
        win = p.binding;
        bestLeft = left;
      }
    }
  }
  const exhausted = pools
    .filter((p) => p.key !== '' && !p.windows.includes(win as QuotaWindow) && isExhausted(p.binding))
    .map((p) => p.binding);
  return { win, pooled: !plan && win !== null, exhausted };
}

/** The limit an account's ring shows; see accountHeadline(). */
export function headlineWindow(windows: QuotaWindow[]): QuotaWindow | null {
  return accountHeadline(windows).win;
}

function leastLeft(windows: QuotaWindow[]): QuotaWindow | null {
  let best: QuotaWindow | null = null;
  let bestLeft = Infinity;
  for (const w of windows) {
    if (isCreditWindow(w)) continue;
    const left = percentLeft(w);
    if (left === null) continue;
    if (left < bestLeft || (left === bestLeft && best && resetMs(w) > resetMs(best))) {
      best = w;
      bestLeft = left;
    }
  }
  return best;
}

function resetMs(w: QuotaWindow): number {
  const t = w.resets_at ? Date.parse(w.resets_at) : NaN;
  return Number.isNaN(t) ? -Infinity : t;
}

export interface WindowNames {
  five: string;
  week: string;
  credits: string;
}

/**
 * Translate the English window labels the providers report ("Session (5h)", "Weekly (7d)",
 * "Opus Weekly", "Codex Spark Session", "Gemini Weekly (7d)") into "5h" / "Weekly" words of
 * the UI language, keeping model names as they are: "주간 · Opus". Unknown labels (model ids)
 * pass through untouched.
 */
export function windowLabel(w: Pick<QuotaWindow, 'id' | 'label'>, names: WindowNames): string {
  if (isCreditWindow(w)) return names.credits;
  const id = w.id;
  if (id === 'five_hour') return names.five;
  if (id === 'seven_day') return names.week;
  const label = w.label.trim().replace(/\s*\((?:5h|7d)\)$/i, '');
  if (/^(?:session|5h|five[ _-]?hour)$/i.test(label)) return names.five;
  if (/^(?:weekly|week|7d|seven[ _-]?day)$/i.test(label)) return names.week;
  const scoped = label.match(/^(.+?)\s+(session|weekly)$/i);
  if (scoped) return `${scoped[2].toLowerCase() === 'session' ? names.five : names.week} · ${scoped[1]}`;
  return w.label;
}
