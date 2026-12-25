import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { I18nContext, LANGS, translate } from '../i18n';
import * as app from '../state/app';
import type { PublicAccount } from '../types';
import { Accounts } from './Accounts';

vi.mock('../components/QuotaDetails', () => ({ QuotaDetails: () => null, syncErrorText: () => '', syncTimeText: () => '' }));

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it.each(LANGS)('says on the card that a service is off in Settings (%s)', async lang => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', { addEventListener: () => {}, removeEventListener: () => {} });
  const account = (id: string, enabled: boolean, provider_enabled: boolean) => ({ id, label: id, provider: 'claude', provider_name: 'Claude',
    source: 'local_auto', enabled, provider_enabled, banked_resets: [], windows: [] }) as unknown as PublicAccount;
  const accounts = [account('on', true, true), account('paused', false, true), account('off', true, false), account('both', false, false)];
  vi.spyOn(app, 'useDashboard').mockReturnValue({ data: { accounts, recommendations: [], timeline: [], generated_at: '2026-01-01T00:00:00Z',
    news: { feed_items: [] } }, loading: false } as unknown as ReturnType<typeof app.useDashboard>);
  vi.spyOn(api, 'accountSelections').mockResolvedValue({ claude: { active: null, eligible: ['on', 'paused', 'off', 'both'] } } as never);
  let view!: ReactTestRenderer;
  await act(async () => {
    view = create(<I18nContext.Provider value={{ lang, t: (key, params) => translate(lang, key, params) }}><Accounts /></I18nContext.Provider>);
  });
  const cards = Object.fromEntries(view.root.findAll(n => n.type === 'li' && String(n.props.className).startsWith('acct-row')).map(card => {
    const use = card.findAll(n => n.type === 'button' && n.props.className === 'acct-token-action')[0];
    const all = card.findAll(n => typeof n.type === 'string');
    const says = (key: Parameters<typeof translate>[1]) => all.some(n => n.children.includes(translate(lang, key)) || String(n.props.title).includes(translate(lang, key)));
    return [card.findByProps({ className: 'acct-name' }).children.join(''), {
      muted: card.props.className.includes(' disabled'), off: says('acct.serviceOff'), paused: says('edit.enabledHelp'), usable: !use.props.disabled,
    }];
  }));
  expect(cards).toEqual({
    on: { muted: false, off: false, paused: false, usable: true },
    paused: { muted: true, off: false, paused: true, usable: true },
    off: { muted: true, off: true, paused: false, usable: false },
    // Switching the account on would not help.
    both: { muted: true, off: true, paused: false, usable: false },
  });
  await act(async () => view.unmount());
});
