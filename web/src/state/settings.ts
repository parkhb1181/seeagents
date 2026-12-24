import type { DeepPartial, Meta, Settings } from '../types';

type Patch = DeepPartial<Settings>;

export function matchesSetting(terms: string[], section: string, text: string): boolean {
  const searchable = (section + ' ' + text).toLowerCase();
  return terms.every(term => searchable.includes(term));
}

/** Another window's saved theme must not override this window's unsaved edits. */
export function observedThemeUpdate(theme: Settings['theme'], pending: Patch | null, saving: Patch | null): Settings['theme'] | undefined {
  return pending?.theme === undefined && saving?.theme === undefined ? theme : undefined;
}

/** Servers may return a path to an element of an array. Arrays are patched as a unit. */
export function withoutInvalidField(patch: Patch, field?: string): Patch {
  if (!field) return {};
  const path = field.replace(/\[.*$/, '').split('.');
  function omit(obj: Record<string, unknown>, index: number): Record<string, unknown> | null {
    const key = path[index];
    if (!Object.prototype.hasOwnProperty.call(obj, key)) return null;
    const copy = { ...obj };
    const value = copy[key];
    if (index + 1 === path.length) {
      delete copy[key];
    } else {
      if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
      const child = omit(value as Record<string, unknown>, index + 1);
      if (!child) return null;
      if (Object.keys(child).length) copy[key] = child;
      else delete copy[key];
    }
    return copy;
  }
  return (omit(patch, 0) ?? {}) as Patch;
}

/** Older phones saved a desktop snapshot, without recording which fields were edited.
 * Migrate differing display and workspace preferences only. New writes store explicit changes. */
export function legacyPhonePreferences(saved: Patch | undefined, desktop: Settings): Patch {
  const prefs: Patch = {};
  if (saved?.theme && saved.theme !== desktop.theme) prefs.theme = saved.theme;
  if (saved?.language && saved.language !== desktop.language) prefs.language = saved.language;
  if (saved?.clock && saved.clock !== desktop.clock) prefs.clock = saved.clock;
  if (saved?.layout && JSON.stringify(saved.layout) !== JSON.stringify(desktop.layout)) prefs.layout = saved.layout;
  if (saved?.sessionMeta && JSON.stringify(saved.sessionMeta) !== JSON.stringify(desktop.sessionMeta)) prefs.sessionMeta = saved.sessionMeta;
  if (saved?.seenBaseline && saved.seenBaseline !== desktop.seenBaseline) prefs.seenBaseline = saved.seenBaseline;
  return prefs;
}

export function compactMinuteOptions(sessions: Settings['sessions']): number[] {
  const limit = sessions.ownedIdleMinutes ?? 60;
  const options = [30, 54, 90, 120, sessions.compactIdleMinutes ?? 54].filter((n) => n >= 5 && n < limit);
  if (options.length === 0 && limit > 5) options.push(limit - 1);
  return [...new Set(options)].sort((a, b) => a - b);
}

/** Explicitly select public diagnostic fields. The server may add unrecognised settings. */
export function diagnostics(settings: Settings, meta: Meta | null, saveFailed: boolean) {
  return {
    exportedAt: new Date().toISOString(),
    meta: meta && { version: meta.version, platform: meta.platform, locale: meta.locale },
    settings: {
      language: settings.language,
      theme: settings.theme,
      defaultView: settings.defaultView,
      sendKey: settings.sendKey,
      refresh: { quota: settings.refresh.quota },
      privacy: { mask: settings.privacy.mask, redactSecrets: settings.privacy.redactSecrets },
    },
    saveFailed,
  };
}

const JOURNAL = 'seeagents.settings.unconfirmed.';

/** Created only when a desktop window leaves with a save outstanding. */
/** Stands for a save error: saved, but not all of it took effect. */
export const NOT_APPLIED = 'settings_not_applied';

export function recordUnconfirmed(key: string | null, patch: Patch | null): string | null {
  if (!key && !patch) return null;
  key ??= JOURNAL + Date.now() + '.' + crypto.getRandomValues(new Uint32Array(1))[0];
  if (patch) localStorage.setItem(key, JSON.stringify(patch));
  else localStorage.removeItem(key);
  return patch ? key : null;
}

export async function replayUnconfirmed(send: (patch: Patch) => Promise<unknown>): Promise<void> {
  let keys: string[];
  try { keys = Object.keys(localStorage).filter(k => k.startsWith(JOURNAL)).sort(); }
  catch { return; }
  const replay = async () => {
    for (const key of keys) {
      const raw = localStorage.getItem(key);
      if (!raw) continue;
      let patch: Patch;
      try { patch = JSON.parse(raw); } catch { continue; }
      if (!patch || typeof patch !== 'object' || Array.isArray(patch)) continue;
      // Older windows journaled whole share lists. Replaying one can undo a revocation.
      delete patch.phoneSessions;
      while (Object.keys(patch).length) {
        try {
          await send(patch);
          break;
        } catch (error) {
          if (!(error instanceof Error && 'status' in error && error.status === 400)) throw error;
          patch = withoutInvalidField(patch, 'field' in error && typeof error.field === 'string' ? error.field : undefined);
        }
      }
      if (localStorage.getItem(key) === raw) localStorage.removeItem(key);
    }
  };
  if (!keys.length) return;
  if (navigator.locks) await navigator.locks.request(JOURNAL, replay);
  else await replay();
}
