import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, isNotShared } from '../api';
import { translate, type TFn } from '../i18n';
import { describeError, errorText, isRawMessage } from './apiError';
import { scheduleError } from './schedule';

const ko: TFn = (k, p) => translate('ko', k, p);
const en: TFn = (k, p) => translate('en', k, p);

describe('describeError', () => {
  it.each([
    [new ApiError(404, 'not found'), 'apiError.notFound'],
    [new ApiError(404, 'not_found'), 'apiError.notFound'],
    [new ApiError(405, 'HTTP 405'), 'apiError.routeMissing'],
    [new ApiError(401, 'unauthorized'), 'apiError.unauthorized'],
    [new ApiError(403, 'forbidden'), 'apiError.forbidden'],
    [new ApiError(409, 'conflict'), 'apiError.conflict'],
    [new ApiError(413, 'message_too_large'), 'apiError.tooLarge'],
    [new ApiError(429, 'rate_limited'), 'apiError.rateLimited'],
    [new ApiError(500, 'HTTP 500'), 'apiError.server'],
    [new ApiError(503, 'Service Unavailable'), 'apiError.server'],
    [new ApiError(504, 'HTTP 504'), 'apiError.timeout'],
    [new ApiError(400, 'bad_folder'), 'apiError.badRequest'],
    [new ApiError(0, 'Failed to fetch'), 'apiError.network'],
    [new ApiError(0, 'signal is aborted without reason'), 'apiError.timeout'],
    [new TypeError('Failed to fetch'), 'apiError.network'],
    [new DOMException('The user aborted a request.', 'AbortError'), 'apiError.timeout'],
  ] as const)('%o → %s', (e, key) => {
    expect(describeError(ko, e).text).toBe(translate('ko', key));
  });

  it('keeps the raw status and message as detail', () => {
    expect(describeError(ko, new ApiError(404, 'not found'))).toEqual({ text: translate('ko', 'apiError.notFound'), detail: '404 not found' });
  });

  it('tells a missing API route apart from a missing item', () => {
    const route = new ApiError(404, 'not_found', undefined, { error: 'not_found', message: 'No such API route.' });
    expect(errorText(en, route)).toBe(translate('en', 'apiError.routeMissing'));
  });

  it('passes through messages the server wrote for people', () => {
    const msg = 'Sign in with the agy CLI (run `agy`), then search for local logins.';
    expect(describeError(ko, new ApiError(400, msg))).toEqual({ text: msg, detail: null });
    expect(describeError(ko, new ApiError(500, 'Claude CLI is not installed.'))).toEqual({ text: 'Claude CLI is not installed.', detail: null });
    expect(describeError(ko, new Error('boom happened here'))).toEqual({ text: 'boom happened here', detail: null });
    expect(describeError(ko, 'plain text')).toEqual({ text: 'plain text', detail: null });
  });

  it('keeps session_not_shared meaningful and isNotShared working', () => {
    const e = new ApiError(403, 'session_not_shared');
    expect(isNotShared(e)).toBe(true);
    expect(errorText(ko, e)).toBe(translate('ko', 'phoneApp.notShared'));
  });

  it('localizes in every language without leaking the raw code', () => {
    for (const t of [ko, en]) expect(errorText(t, new ApiError(404, 'not found'))).not.toMatch(/not found$/);
  });

  it.each(['ko', 'en', 'ja', 'zh-CN'] as const)('says where the path of a CLI that was not found goes (%s)', lang => {
    const t: TFn = (k, p) => translate(lang, k, p);
    for (const [cli, field] of [['claude', 'set.claudePath'], ['codex', 'set.codexPath']] as const) {
      const said = errorText(t, new ApiError(500, `cli_missing; cli: ${cli}`));
      for (const part of [cli, t('set.sessions'), t(field), t('nav.settings')]) expect(said).toContain(part);
      expect(said).not.toContain('cli_missing');
    }
    // It has no field there.
    expect(errorText(t, new ApiError(500, 'cli_missing; cli: agy'))).toBe(t('apiError.cliMissingAgy'));
    // A schedule keeps the code of its last error.
    expect(scheduleError(t, 'cli_missing; cli: agy')).toContain(t('apiError.cliMissingAgy'));
  });

  it.each([['push_behind', 'git.pushBehind'], ['push_refused', 'git.pushRefused'], ['push_hook', 'git.pushHook']] as const)('explains %s, with what Git said', (code, key) => {
    const git = '[rejected] (fetch first)';
    const e = new ApiError(409, `${code}; git: ${git}`);
    expect(describeError(ko, e)).toEqual({ text: translate('ko', key), said: git, detail: `409 ${e.message}` });
    expect(errorText(ko, new ApiError(409, `${code}; git: `))).toBe(`${translate('ko', key)}\n—`);
  });

  it.each([['ko', '보호'], ['en', 'protected'], ['ja', '保護'], ['zh-CN', '保护']] as const)('guesses no reason for a push the remote refused (%s)', (lang, guess) => {
    const said = '[remote rejected] (push declined due to repository rule violations)\n- Push cannot contain secrets';
    const { text } = describeError((k, p) => translate(lang, k, p), new ApiError(400, `push_refused; git: ${said}`));
    expect(text).not.toContain(guess);
    expect(text).not.toContain('PR');
  });

  it('feeds schedule errors: known codes by name, others localized', () => {
    expect(scheduleError(ko, new ApiError(400, 'too_many'))).toBe(translate('ko', 'library.err.tooMany'));
    expect(scheduleError(ko, new ApiError(404, 'not found'))).toBe(translate('ko', 'common.failed', { msg: translate('ko', 'apiError.notFound') }));
  });
});

describe('an account that cannot be removed yet', () => {
  afterEach(() => vi.unstubAllGlobals());
  it.each([
    ['quota_account_busy', 'gpt.busy'],
    ['Wait for active Codex work to finish before changing the GPT account.', 'gpt.busy'],
    ['quota_account_native_open', 'gpt.nativeOpen'],
    ['quota_account_unreadable', 'gpt.unreadable'],
  ] as const)('says why: %s', async (message, key) => {
    vi.stubGlobal('fetch', vi.fn(async () => Response.json({ error: 'gpt_account', message }, { status: 409 })));
    const refused = await api.deleteAccount('a').then(() => null, (e: unknown) => e);
    expect(errorText(ko, refused)).toBe(translate('ko', key));
  });
});

it('says that a schedule cannot be changed while its message goes out', () => {
  expect(errorText(ko, new ApiError(400, 'already_starting'))).toBe(translate('ko', 'library.err.starting'));
});

it.each(['en', 'ko', 'ja', 'zh-CN'] as const)('names the attachments that are gone (%s)', lang => {
  const id = '20d002a2-e6a8-44c5-b9b1-b57b02ee42fb';
  const files = [{ name: `${id}--한글 name.xlsx`, index: 1 }, { name: `${id}.png`, index: 3 }];
  const t: TFn = (k, p) => translate(lang, k, p);
  const text = errorText(t, new ApiError(400, 'attachment_missing', undefined, { error: 'attachment_missing', files }));
  expect(text).toContain(`한글 name.xlsx, ${t('composer.imageAlt')} 3`);
  expect(text).not.toContain(id);
});

it.each(['en', 'ko', 'ja', 'zh-CN'] as const)('names the folder of a session that is not there any more (%s)', lang => {
  const t: TFn = (k, p) => translate(lang, k, p);
  const folder = '/Users/me/옛 폴더; a';
  const text = t('apiError.folderMissing', { folder });
  expect(text).toContain(folder);
  expect(errorText(t, new ApiError(400, `folder_missing; folder: ${folder}`))).toBe(text);
  // As a schedule or a rewind keeps it: the text alone.
  expect(errorText(t, `folder_missing; folder: ${folder}`)).toBe(text);
  expect(errorText(t, new ApiError(400, 'background_tasks_running'))).toBe(t('apiError.backgroundTasks'));
});

describe.each(['en', 'ko', 'ja', 'zh-CN'] as const)('a refused review operation (%s)', lang => {
  const t: TFn = (k, p) => translate(lang, k, p);
  it.each([
    'hunk_changed', 'file_changed', 'not_changed', 'filtered', 'mode_changed', 'binary', 'non_utf8', 'untracked', 'bad_hunk',
    'unsupported_discard_path', 'bad_path', 'no_trash', 'bad_trash', 'session_busy', 'git_timeout', 'gh_timeout',
    'git_output_too_large', 'no_folder', 'nothing_staged', 'staged_outside', 'operation_in_progress', 'bad_message', 'bad_title',
  ])('%s has a text of its own', code => {
    const text = errorText(t, new ApiError(400, code));
    expect(text).not.toContain(code);
    expect(text).not.toBe(t('apiError.badRequest'));
    // Discarding stopped half way: where the copies are is still told.
    const partly = errorText(t, new ApiError(400, `${code}; backups: /tmp/a.discarded`));
    expect(partly).toBe(`${text} ${t('review.backups', { paths: '/tmp/a.discarded' })}`);
  });
});

it.each(['en', 'ko', 'ja', 'zh-CN'] as const)('does not ask to wait only for a session that is open elsewhere (%s)', lang => {
  const t: TFn = (k, p) => translate(lang, k, p);
  expect(errorText(t, new ApiError(400, 'session_busy'))).not.toBe(t('rewind.busy'));
});

describe('isRawMessage', () => {
  it.each(['not_found', 'HTTP 502', 'not found', 'Failed to fetch', 'session_still_running', ''])('%s is raw', (m) => {
    expect(isRawMessage(m)).toBe(true);
  });
  it.each(['No such provider.', 'Wait for active Codex work to finish', '저장 공간이 부족합니다'])('%s is a sentence', (m) => {
    expect(isRawMessage(m)).toBe(false);
  });
});
