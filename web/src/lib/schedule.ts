import type { TFn, TKey } from '../i18n';
import type { ScheduleInput } from '../types';
import { errorText } from './apiError';

/** Window event: schedules were changed in the library, so other views read them again. */
export const SCHEDULES_CHANGED = 'seeagents:schedules';

/** The limit banner's prompt, which picks the work up again (agents read English best). */
export const CONTINUE = 'Continue where you left off before the usage limit stopped you.';

const ERR_KEYS: Record<string, TKey> = {
  bad_prompt: 'library.err.prompt',
  bad_name: 'library.err.name',
  bad_folder: 'library.err.folder',
  bad_time: 'library.err.time',
  bad_days: 'library.err.days',
  bad_interval: 'library.err.interval',
  too_many: 'library.err.tooMany',
  already_continued: 'library.err.continued',
};

/** A schedule the server refused, in words: a known code by name, anything else as given. */
export function scheduleError(t: TFn, e: unknown): string {
  const code = e instanceof Error ? e.message : String(e);
  const known = ERR_KEYS[code];
  return known ? t(known) : t('common.failed', { msg: errorText(t, e) });
}

/** A resume target is provider-scoped. Preserve it when editing the schedule. */
export function scheduleInput(form: ScheduleInput, initial: ScheduleInput | null): ScheduleInput | null {
  if (initial?.resume && initial.provider !== form.provider) return null;
  let when = form.when;
  if (when.kind === 'once') {
    const at = new Date(when.at);
    if (!Number.isFinite(at.getTime())) return null;
    when = { kind: 'once', at: at.toISOString() };
  }
  return { ...form, when, enabled: initial?.enabled ?? form.enabled, resume: initial?.resume ?? null };
}
