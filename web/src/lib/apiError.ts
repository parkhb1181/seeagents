import type { TFn, TKey } from '../i18n';
import { attachedFilename } from './attach';

export interface ErrorDescription {
  /** What to show: a localized sentence, or the server's own message when it wrote one. */
  text: string;
  /** What Git and the server or a hook printed, which `text` points to: lines to show below it. */
  said?: string;
  /** The raw status and message behind a localized `text` (for a tooltip), else null. */
  detail: string | null;
}

/** Generic transport words that say nothing a user can act on. */
const GENERIC = new Set([
  'not found', 'forbidden', 'unauthorized', 'bad request', 'internal server error', 'conflict',
  'network error', 'failed to fetch', 'load failed', 'service unavailable', 'bad gateway', 'gateway timeout',
  'too many requests', 'payload too large',
]);

/** Codes whose meaning the UI already has a sentence for. */
const KNOWN: Record<string, TKey> = {
  session_not_shared: 'phoneApp.notShared',
  local_session_creation: 'phoneApp.noCreation',
  permission_computer_only: 'phoneApp.permissionOnComputer',
  goal_computer_only: 'phoneApp.goalOnComputer',
  start_unconfirmed: 'library.err.startUnconfirmed',
  start_pending: 'library.err.startPending',
  push_changed: 'git.pushChanged',
  no_push_target: 'git.noPushTarget',
  still_staged: 'git.stillStaged',
  hunk_changed: 'review.err.changed',
  file_changed: 'review.err.changed',
  not_changed: 'review.err.changed',
  filtered: 'review.err.wholeFile',
  mode_changed: 'review.err.wholeFile',
  binary: 'review.err.wholeFile',
  non_utf8: 'review.err.wholeFile',
  untracked: 'review.err.wholeFile',
  bad_hunk: 'review.err.wholeFile',
  unsupported_discard_path: 'review.err.notRegular',
  bad_path: 'review.err.notRegular',
  no_trash: 'review.err.noBackup',
  bad_trash: 'review.err.noBackup',
  git_output_too_large: 'review.err.tooMany',
  no_folder: 'review.err.noFolder',
  nothing_staged: 'review.err.nothingStaged',
  staged_outside: 'review.err.stagedOutside',
  operation_in_progress: 'review.err.unfinished',
  bad_message: 'apiError.tooLarge',
  bad_title: 'apiError.tooLarge',
  session_busy: 'apiError.sessionBusy',
  turn_settings_differ: 'apiError.sessionBusy',
  background_tasks_running: 'apiError.backgroundTasks',
  preview_phone_off: 'preview.needAccess',
  preview_no_phone: 'preview.needPhone',
  preview_port_refused: 'preview.errPort',
  preview_ports_unknown: 'preview.errUnknown',
  too_many_previews: 'preview.errMany',
  git_timeout: 'apiError.timeout',
  preview_changed: 'rewind.err.changed',
  restore_conflict: 'rewind.err.conflict',
  restore_incomplete: 'rewind.err.incomplete',
  checkpoint_timeout: 'rewind.err.slow',
  unsupported_info_attributes: 'rewind.err.attributes',
  unsupported_index_flags: 'rewind.err.indexFlags',
  unsupported_path: 'rewind.err.path',
  gh_timeout: 'apiError.timeout',
  already_starting: 'library.err.starting',
  already_continued: 'library.err.continued',
  'too many terminals open': 'terminal.tooMany',
  quota_account_busy: 'gpt.busy',
  'Wait for active Codex work to finish before changing the GPT account.': 'gpt.busy',
  quota_account_native_open: 'gpt.nativeOpen',
  quota_account_reconnect: 'gpt.reconnect',
  quota_account_unavailable: 'gpt.unavailable',
  quota_account_unreadable: 'gpt.unreadable',
};

/**
 * A message the server did not write for people: an error code ("not_found",
 * "session_not_found"), "HTTP 502", a browser fetch failure or a bare HTTP reason phrase.
 * Anything else (a sentence such as "Sign in with the agy CLI (run `agy`) …") is shown as is.
 */
export function isRawMessage(message: string): boolean {
  const m = message.trim();
  if (!m) return true;
  if (/^[a-z][a-z0-9]*(?:[_.-][a-z0-9]+)*$/.test(m)) return true;
  if (/^HTTP \d{3}\b/.test(m)) return true;
  if (/^NetworkError\b/.test(m)) return true;
  if (/\b(?:aborted|timed? ?out|timeout)\b/i.test(m) && m.length < 80) return true;
  return GENERIC.has(m.toLowerCase().replace(/[.!]$/, ''));
}

/** The message was not sent: a file attached to it is no longer on the computer. */
export const isAttachmentMissing = (e: unknown): boolean =>
  e instanceof Error && e.message === 'attachment_missing';

/** The message was not sent: the running turn has another model, effort, speed or permission. */
export const isTurnSettings = (e: unknown): boolean =>
  e instanceof Error && e.message === 'turn_settings_differ';

/** The message was not sent: it needs a new process, which would end the session's
 * background tasks. */
export const isBackgroundTasks = (e: unknown): boolean =>
  e instanceof Error && e.message === 'background_tasks_running';

/** The message certainly did not reach the agent: the server says so, or a check in front of
 * it refused the request. Any other failure may have come after the message went out. */
export function isRefusedSend(e: unknown): boolean {
  const { status, details, undelivered } = (e ?? {}) as { status?: number; details?: { sent?: unknown } | null; undelivered?: boolean };
  return details?.sent === false || (!undelivered && [401, 403, 404, 422].includes(status ?? 0));
}

function statusKey(status: number, message: string, body: unknown): TKey {
  const timeout = /\b(?:abort(?:ed)?|timed? ?out|timeout)\b/i.test(message);
  if (status === 0) return timeout ? 'apiError.timeout' : 'apiError.network';
  if (status === 401) return 'apiError.unauthorized';
  if (status === 403) return 'apiError.forbidden';
  if (status === 404 || status === 405) {
    const said = (body as { message?: unknown } | null | undefined)?.message;
    return status === 405 || said === 'No such API route.' ? 'apiError.routeMissing' : 'apiError.notFound';
  }
  if (status === 408 || status === 504) return 'apiError.timeout';
  if (status === 409) return 'apiError.conflict';
  if (status === 413) return 'apiError.tooLarge';
  if (status === 429) return 'apiError.rateLimited';
  if (status >= 500) return 'apiError.server';
  return 'apiError.badRequest';
}

/** Where the path of an agent's program can be given in Settings, as its labels read there. */
export const cliPathPlace = (t: TFn, cli: 'claude' | 'codex') =>
  ({ section: t('set.sessions'), field: t(cli === 'claude' ? 'set.claudePath' : 'set.codexPath') });

/** The agent's program was not found on the computer: `cli_missing; cli: <name>`. */
export function cliMissingText(t: TFn, cli: string): string {
  if (cli !== 'claude' && cli !== 'codex') return t('apiError.cliMissingAgy');
  return t('apiError.cliMissing', { cli, ...cliPathPlace(t, cli) });
}

/** A push that Git or the remote refused: `<code>; git: <what they said>`. */
const PUSH: Record<string, TKey> = { push_behind: 'git.pushBehind', push_refused: 'git.pushRefused', push_hook: 'git.pushHook' };

/**
 * Turn a failed request into words for the UI. HTTP statuses, error codes and network
 * failures become a localized sentence, with the raw status and message kept in `detail`;
 * a message the server already wrote for people passes through untouched.
 */
export function describeError(t: TFn, e: unknown): ErrorDescription {
  const message = e instanceof Error ? e.message : String(e ?? '');
  const status = typeof (e as { status?: unknown } | null)?.status === 'number' ? (e as { status: number }).status : null;
  const name = e instanceof Error ? e.name : '';
  // A discard that stopped after it had made copies: `<code>; backups: <paths>`.
  const [, code, paths] = /^([a-z_\d]+); backups: ([\s\S]+)$/.exec(message) ?? [];
  if (code) {
    const { text } = describeError(t, Object.assign(new Error(code), { status }));
    return { text: `${text} ${t('review.backups', { paths })}`, detail: `${status} ${message}` };
  }
  // The session's folder was moved or deleted: `folder_missing; folder: <path>`.
  const [, folder] = /^folder_missing; folder: ([\s\S]*)$/.exec(message) ?? [];
  if (folder !== undefined) return { text: t('apiError.folderMissing', { folder }), detail: status == null ? message : `${status} ${message}` };
  const [, cli] = /^cli_missing; cli: (\w+)$/.exec(message) ?? [];
  if (cli) return { text: cliMissingText(t, cli), detail: status == null ? message : `${status} ${message}` };
  // A checkpoint was refused: `large_untracked_file; file: <path>`.
  const [, file] = /^large_untracked_file; file: ([\s\S]*)$/.exec(message) ?? [];
  if (file !== undefined) return { text: t('rewind.err.largeFile', { file }), detail: status == null ? message : `${status} ${message}` };
  const [, refused, git] = /^(push_\w+); git: ([\s\S]*)$/.exec(message) ?? [];
  if (PUSH[refused]) return { text: t(PUSH[refused]), said: git.trim() || '—', detail: status == null ? message : `${status} ${message}` };
  const known = KNOWN[message.trim()];
  if (known) return { text: t(known), detail: status == null ? message : `${status} ${message}` };
  if (isAttachmentMissing(e)) {
    const files = (e as { details?: { files?: { name: string; index: number }[] } }).details?.files ?? [];
    // An image has no name of its own: called as its chip is.
    const names = files.map(f => attachedFilename(f.name) ?? `${t('composer.imageAlt')} ${f.index}`).join(', ');
    return { text: t('composer.attachmentMissing', { names }), detail: `${status} ${message}` };
  }
  if (name === 'AbortError' || name === 'TimeoutError') return { text: t('apiError.timeout'), detail: message || name };
  if (status === null) {
    // Not from the API (a TypeError from fetch, a thrown string…): only translate obvious transport failures.
    if (/^(?:failed to fetch|load failed|network ?error\b)/i.test(message)) return { text: t('apiError.network'), detail: message };
    return { text: message, detail: null };
  }
  if (!isRawMessage(message)) return { text: message, detail: null };
  const body = (e as { details?: unknown }).details;
  return { text: t(statusKey(status, message, body)), detail: status ? `${status} ${message}` : message };
}

/** describeError() as text alone (detail dropped). */
export function errorText(t: TFn, e: unknown): string {
  const { text, said } = describeError(t, e);
  return said ? `${text}\n${said}` : text;
}
