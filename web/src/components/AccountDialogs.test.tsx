import { afterEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { I18nContext, LANGS, translate } from '../i18n';
import type { PublicAccount } from '../types';
import { EditAccountDialog } from './AccountDialogs';
import { ClaudeCliLogin } from './ClaudeCliLogin';
import { ProfileSection } from './AccountProfile';

vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return { useSettings: () => ({ settings: DEFAULT_SETTINGS }), useDashboard: () => ({ refresh: () => {} }) };
});
vi.mock('./ui', () => ({
  Dialog: ({ children }: { children: unknown }) => children,
  ProviderMark: () => null,
  Switch: () => null,
  CopyButton: () => null,
}));

let view: ReactTestRenderer;
afterEach(async () => { await act(async () => { view.unmount(); }); vi.unstubAllGlobals(); });

const account = { id: 'a', provider: 'codex', label: 'Work', enabled: true } as unknown as PublicAccount;
const press = async (label: string) => {
  const button = view.root.findAll(n => n.type === 'button' && JSON.stringify(n.children.map(c => typeof c === 'string' ? c : '')).includes(label))[0];
  await act(async () => { button.props.onClick(); });
};

it.each([
  ['quota_account_busy', 'gpt.busy'],
  ['quota_account_native_open', 'gpt.nativeOpen'],
  ['quota_account_unreadable', 'gpt.unreadable'],
] as const)('says in the dialog why an account cannot be removed: %s', async (message, key) => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const fetch = vi.fn(async () => Response.json({ error: 'gpt_account', message }, { status: 409 }));
  vi.stubGlobal('fetch', fetch);
  const onClose = vi.fn();
  await act(async () => { view = create(<EditAccountDialog account={account} runsSessions onClose={onClose} />); });
  await press(translate('en', 'edit.remove'));
  expect(JSON.stringify(view.toJSON())).toContain(translate('en', 'edit.removeSelected'));
  await press(translate('en', 'edit.removeYes'));
  expect(fetch).toHaveBeenCalledOnce();
  const shown = JSON.stringify(view.toJSON());
  expect(shown).toContain(translate('en', key));
  expect(shown).not.toContain(message);
  expect(onClose).not.toHaveBeenCalled();
});

it.each(LANGS)('explains an unchecked Claude profile without asking for sign-in in %s', async lang => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('fetch', async () => Response.json([{
    account_id: account.id, state: 'credential_vault_disabled', login_command: 'claude auth login',
  }]));
  await act(async () => {
    view = create(
      <I18nContext.Provider value={{ lang, t: (key, params) => translate(lang, key, params) }}>
        <ProfileSection account={{ ...account, provider: 'claude' }} />
      </I18nContext.Provider>,
    );
  });
  const shown = JSON.stringify(view.toJSON());
  expect(shown).toContain(translate(lang, 'set.vault'));
  expect(shown).not.toContain('claude auth login');
});

it.each(LANGS)('stops polling and names the setting blocking Claude sign-in in %s', async lang => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ id: 'login-test', opened: true, cli_found: true, command: 'claude' }))
    .mockImplementation(async () => Response.json({ error: 'credential_vault_disabled' }, { status: 403 }));
  vi.stubGlobal('fetch', fetch);
  const onDone = vi.fn();
  try {
    await act(async () => {
      view = create(
        <I18nContext.Provider value={{ lang, t: (key, params) => translate(lang, key, params) }}>
          <ClaudeCliLogin onDone={onDone} onCancel={vi.fn()} />
        </I18nContext.Provider>,
      );
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(12000); });
    expect(JSON.stringify(view.toJSON())).toContain(translate(lang, 'set.vault'));
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(onDone).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});
