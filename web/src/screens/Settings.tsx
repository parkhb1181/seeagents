import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Bell, CircleHelp, Download, FlaskConical, Keyboard, MessagesSquare, Settings as Gear, Shield, SlidersHorizontal, Smartphone, Users, X } from 'lucide-react';
import { DelegateModelPicker, NewSessionModelPicker } from '../components/DelegateModelPicker';
import { api } from '../api';
import { downloadBlob } from '../lib/actions';
import { MOD, nextNeedsKeys } from '../components/Shortcuts';
import { phoneMode } from '../lib/phone';
import { SEND_KEYS } from '../lib/sendKey';
import { PriceEditor, ThresholdEditor } from '../components/QuotaSettings';
import { AddAccountDialog } from '../components/AccountDialogs';
import { Switch } from '../components/ui';
import { PreviewPanel } from '../components/Previews';
import { LANGS, LANG_NAMES, useT, type TKey } from '../i18n';
import { compactMinuteOptions, diagnostics, matchesSetting } from '../state/settings';
import { fmtTime } from '../lib/format';
import { useFieldDraft } from '../lib/fieldDraft';
import { pairingError } from '../lib/pairing';
import { useAppUpdate } from '../lib/appUpdate';
import { UpdateConfirm } from '../components/UpdateButton';
import { useDashboard, useSettings } from '../state/app';
import { NOT_APPLIED } from '../state/settings';
import type { LangSetting, PairingOffer, QuotaRefresh, RemoteStatus, Settings as SettingsShape } from '../types';

type Row =
  | { kind: 'newSessionModel' | 'delegateModel'; label: string; desc?: string }
  | { kind: 'toggle'; label: string; desc?: string; disabled?: boolean; value: boolean; set: (v: boolean) => void }
  | { kind: 'select'; label: string; desc?: string; disabled?: boolean; value: string; options: { value: string; label: string }[]; set: (v: string) => void }
  | { kind: 'text'; label: string; desc?: string; value: string; placeholder?: string; set: (v: string) => void }
  | { kind: 'time'; label: string; desc?: string; start: string; end: string; disabled: boolean; set: (start: string, end: string) => void }
  | { kind: 'button'; label: string; desc?: string; disabled?: boolean; action: string; primary?: boolean; onClick: () => void }
  | { kind: 'info'; label: string; desc?: string; value: string; mono?: boolean };

interface Section {
  id: string;
  label: string;
  desc: string;
  note?: string;
  rows: Row[];
  extra?: { searchText: string; content: ReactNode };
}

const SECTION_IDS = ['general', 'accounts', 'sessions', 'notify', 'phone', 'privacy', 'shortcuts', 'updates', 'labs', 'about'] as const;
/** The tab a link names (`#/settings?tab=…`). */
function askedTab() {
  const asked = new URLSearchParams(location.hash.split('?')[1] ?? '').get('tab');
  return (['phone', 'labs', 'updates'] as const).find(id => id === asked);
}
type SectionId = (typeof SECTION_IDS)[number];
const SECTION_ICONS = { general: SlidersHorizontal, accounts: Users, sessions: MessagesSquare, notify: Bell,
  phone: Smartphone, privacy: Shield, shortcuts: Keyboard, labs: FlaskConical, updates: Download, about: CircleHelp } satisfies Record<SectionId, typeof Bell>;

const splitList = (v: string) => v.split(/[,\n]/).map((s) => s.trim()).filter(Boolean);

export function TextRow({ row }: { row: Extract<Row, { kind: 'text' }> }) {
  const { draft, edit, finish, reset } = useFieldDraft(row.value);
  const commit = () => { if (finish() && draft !== row.value) row.set(draft); };
  return (
    <input
      className="input"
      aria-label={row.label}
      value={draft}
      placeholder={row.placeholder}
      spellCheck={false}
      onChange={(e) => edit(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
        if (e.key === 'Enter') commit();
        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          reset();
        }
      }}
    />
  );
}

function RowControl({ row }: { row: Row }) {
  const { t } = useT();
  switch (row.kind) {
    case 'newSessionModel':
      return <NewSessionModelPicker showLabel={false} />;
    case 'delegateModel':
      return <DelegateModelPicker showLabel={false} />;
    case 'toggle':
      return <Switch checked={row.value} onChange={row.set} label={row.label} disabled={row.disabled} />;
    case 'select':
      return (
        <select className="input" aria-label={row.label} disabled={row.disabled} value={row.value} onChange={(e) => row.set(e.target.value)}>
          {row.options.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
      );
    case 'text':
      return <TextRow row={row} />;
    case 'time':
      return (
        <span className="time-range">
          <input className="input" type="time" aria-label={t('set.quietStart')} value={row.start} disabled={row.disabled} onChange={(e) => e.target.value && row.set(e.target.value, row.end)} />
          <span aria-hidden="true">–</span>
          <input className="input" type="time" aria-label={t('set.quietEnd')} value={row.end} disabled={row.disabled} onChange={(e) => e.target.value && row.set(row.start, e.target.value)} />
        </span>
      );
    case 'button':
      return (
        <button type="button" className={`btn${row.primary ? ' btn-primary' : ''}`} disabled={row.disabled} onClick={row.onClick}>
          {row.action}
        </button>
      );
    case 'info':
      return <span className={row.mono ? 'kbd-text' : 'info-value'}>{row.value}</span>;
  }
}

export function Settings() {
  const { t, lang } = useT();
  const phone = phoneMode();
  const appUpdate = useAppUpdate();
  const { settings: s, meta, patch, saveError } = useSettings();
  const phoneLab = s.labs?.phone === true;
  const dashboard = useDashboard();
  const [tab, setTab] = useState<SectionId>(() => askedTab() ?? 'general');
  // The tray can ask for a tab while Settings is open.
  useEffect(() => {
    const go = () => { const asked = askedTab(); if (asked) { setQuery(''); setTab(asked); } };
    window.addEventListener('hashchange', go);
    return () => window.removeEventListener('hashchange', go);
  }, []);
  const [query, setQuery] = useState('');
  const [adding, setAdding] = useState(false);
  const [update, setUpdate] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [remote, setRemote] = useState<RemoteStatus | null>(null);
  const [offer, setOffer] = useState<PairingOffer | null>(null);
  const [phoneError, setPhoneError] = useState<string | null>(null);
  const [phoneBusy, setPhoneBusy] = useState(false);
  const phoneLock = useRef(false);
  const [remoteError, setRemoteError] = useState<string | null>(null);
  const remoteSequence = useRef(0);

  // Phone access status, polled only while its tab is open (a paired phone shows up here).
  useEffect(() => {
    if (phone || !phoneLab || (tab !== 'phone' && !query)) return;
    let live = true;
    const load = () => {
      if (phoneLock.current) return;
      const seq = ++remoteSequence.current;
      api.getRemote().then(
        r => { if (live && seq === remoteSequence.current) { setRemote(r); setRemoteError(r.error ?? null); } },
        e => { if (live && seq === remoteSequence.current) setRemoteError(e instanceof Error ? e.message : String(e)); },
      );
    };
    load();
    const timer = setInterval(load, 3000);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [tab, query, phone, phoneLab]);
  useEffect(() => {
    // Drop the QR once it was used (a new phone appeared) or expired.
    if (offer && remote && (!remote.enabled || !remote.offer_expires_at)) setOffer(null);
  }, [offer, remote]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented && !e.isComposing && e.keyCode !== 229) location.hash = '#/';
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const connected = (provider: string) =>
    t('set.connected', { n: dashboard.data?.accounts.filter((a) => a.provider === provider).length ?? 0 });
  const minutes = (values: number[], zero?: TKey) =>
    values.map((v) => ({
      value: String(v),
      label: v === 0 && zero ? t(zero) : v >= 60 && v % 60 === 0 ? t('set.hours', { n: v / 60 }) : t('set.minutes', { n: v }),
    }));
  const compactOptions = compactMinuteOptions(s.sessions);
  const compactMinutes = s.sessions.compactIdleMinutes ?? 54;
  const version = meta?.version ?? '—';
  const os = meta?.platform === 'macos' ? 'macOS' : meta?.platform === 'linux' ? 'Linux' : 'Windows';

  const ready = appUpdate.update;
  const checkUpdates = () => {
    setUpdate(t('common.loading'));
    api.checkUpdates().then(
      (u) => setUpdate(u.last_error ? t('common.failed', { msg: u.last_error }) : u.update_available ? t('set.updateAvailable', { v: u.latest_version ?? '' })
        // No version was looked up (the app's own updater does that): never call it up to date.
        : t(u.latest_version ? 'set.upToDate' : 'set.updateByApp')),
      (e: unknown) => setUpdate(t('common.failed', { msg: e instanceof Error ? e.message : String(e) })),
    );
  };
  const copyDataDir = () => {
    if (!meta?.dataDir) return;
    navigator.clipboard?.writeText(meta.dataDir).then(
      () => setCopied(true),
      () => {},
    );
  };
  const exportDiagnostics = async () => {
    const responsiveness = await api.getResponsiveness().catch(() => undefined);
    const body = { ...diagnostics(s, meta, saveError !== null), responsiveness };
    downloadBlob(new Blob([JSON.stringify(body, null, 2)], { type: 'application/json' }), 'seeagents-diagnostics.json');
  };

  const errorText = (e: unknown) => pairingError(t, e);
  const phoneAction = async (action: () => Promise<void>) => {
    if (phoneLock.current) return;
    phoneLock.current = true;
    remoteSequence.current++;
    setPhoneBusy(true);
    setPhoneError(null);
    try { await action(); } catch (e) { setPhoneError(errorText(e)); }
    finally { phoneLock.current = false; setPhoneBusy(false); }
  };
  const updateRemote = (r: RemoteStatus) => {
    setRemote(r);
    setRemoteError(r.error ?? null);
  };
  const pairPhone = () => void phoneAction(async () => {
    const o = await api.pairPhone();
    updateRemote(await api.getRemote());
    setOffer(o);
  });
  const disablePhone = () => void phoneAction(async () => {
    updateRemote(await api.disableRemote());
    setOffer(null);
  });
  const removePhone = (id: string) => void phoneAction(async () => updateRemote(await api.removePhone(id)));
  const clock = (iso: string) => fmtTime(iso, lang, s.clock);
  /** Notices that leave this computer: to a paired phone, ntfy or a webhook. */
  const outsideRows: Row[] = [
    {
      kind: 'select',
      label: t('phone.external'),
      desc: t('phone.externalDesc'),
      value: s.externalNotify.kind,
      options: [
        { value: 'off', label: t('phone.externalOff') },
        { value: 'ntfy', label: 'ntfy' },
        { value: 'webhook', label: 'Webhook (JSON)' },
      ],
      set: (v) => patch({ externalNotify: { kind: v as 'off' | 'ntfy' | 'webhook' } }),
    },
    ...(s.externalNotify.kind !== 'off'
      ? [
          {
            kind: 'text',
            label: t('phone.externalUrl'),
            value: s.externalNotify.url,
            placeholder: s.externalNotify.kind === 'ntfy' ? 'https://ntfy.sh/your-secret-topic' : 'https://example.com/hook',
            set: (v: string) => patch({ externalNotify: { url: v.trim() } }),
          } as Row,
        ]
      : []),
    ...(phoneLab || s.externalNotify.kind !== 'off' ? [
      { kind: 'toggle', label: t('phone.pushNeeds'), value: s.phoneNotify.needs, set: (v) => patch({ phoneNotify: { needs: v } }) },
      { kind: 'toggle', label: t('phone.pushApprovals'), value: s.phoneNotify.approvals, set: (v) => patch({ phoneNotify: { approvals: v } }) },
      { kind: 'toggle', label: t('phone.pushFailed'), value: s.phoneNotify.failed, set: (v) => patch({ phoneNotify: { failed: v } }) },
      { kind: 'toggle', label: t('phone.pushDone'), value: s.phoneNotify.done, set: (v) => patch({ phoneNotify: { done: v } }) },
      { kind: 'toggle', label: t('phone.pushQuietHours'), value: s.phoneNotify.quietHours ?? true, set: (v) => patch({ phoneNotify: { quietHours: v } }) },
      { kind: 'text', label: t('phone.mutedProjects'), desc: t('phone.mutedProjectsDesc'), value: (s.phoneNotify.mutedProjects ?? []).join(', '), set: (v) => patch({ phoneNotify: { mutedProjects: splitList(v) } }) },
    ] as Row[] : []),
  ];
  const phoneRows: Row[] = [
    {
      kind: 'info',
      label: t('phone.status'),
      desc: t('phone.firewall'),
      value: !remote ? (remoteError ? t('common.failed', { msg: remoteError }) : t('common.loading')) : remote.enabled
        ? [remote.address && t('phone.statusOn', { address: remote.address }), remote.direct.on ? t(remote.direct.state === 'ready' ? 'phone.directOn' : 'phone.directWaiting') : remote.relay_url && (remote.relay_connected ? t('phone.relayOn') : t('phone.relayConnecting'))]
            .filter(Boolean)
            .join(' · ') || t('phone.statusOnRelay')
        : t('phone.statusOff'),
    },
    {
      kind: 'toggle',
      label: t('direct.title'),
      desc: t('direct.settingsDesc'),
      value: Boolean(remote?.enabled && remote.direct.on),
      disabled: phoneBusy || !remote,
      set: (v) => void phoneAction(async () => { updateRemote(await api.setDirect(v)); setOffer(null); }),
    },
    {
      kind: 'text',
      label: t('phone.relay'),
      desc: t('phone.relayDesc'),
      value: remote?.relay_url ?? '',
      placeholder: 'https://relay.example.com',
      set: (v) => void phoneAction(async () => updateRemote(await api.setRelay(v.trim() || null))),
    },
    {
      kind: 'toggle',
      label: t('phone.lanHttp'),
      desc: t('phone.lanHttpDesc'),
      value: remote?.lan_http ?? false,
      disabled: phoneBusy || !remote,
      set: (v) => void phoneAction(async () => updateRemote(await api.setLanHttp(v))),
    },
    { kind: 'toggle', label: t('phone.approvals'), desc: t('phone.approvalsDesc'), value: s.phoneApprovals, set: (v) => patch({ phoneApprovals: v }) },
    { kind: 'toggle', label: t('phone.pushWhenActive'), desc: t('phone.pushWhenActiveDesc'), value: s.phoneNotify.whenActive, set: (v) => patch({ phoneNotify: { whenActive: v } }) },
    { kind: 'button', label: t('phone.pair'), desc: t('phone.pairDesc'), disabled: phoneBusy, action: t('phone.pairAction'), primary: true, onClick: pairPhone },
    ...(remote?.devices ?? []).map(
      (d): Row => ({
        kind: 'button',
        label: d.name,
        desc: d.last_seen ? t('phone.lastSeen', { time: clock(d.last_seen) }) : t('phone.neverSeen'),
        action: t('phone.remove'), disabled: phoneBusy,
        onClick: () => removePhone(d.id),
      }),
    ),
    ...(remote?.enabled
      ? [{ kind: 'button', label: t('phone.turnOff'), desc: t('phone.turnOffDesc'), action: t('phone.turnOffAction'), disabled: phoneBusy, onClick: disablePhone } as Row]
      : []),
  ];
  const phoneQr = offer && (
    <div className="card settings-card phone-qr">
      <img src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(offer.qr_svg)}`} alt={t('phone.qrAlt')} width={240} height={240} />
      <p className="muted small">{t('phone.expires', { time: clock(offer.expires_at) })}</p>
      <p className="muted small">{t('phone.linkHint')}</p>
      <code className="kbd-text phone-url">{offer.url}</code>
    </div>
  );

  const sections: Record<SectionId, Section> = {
    general: {
      id: 'general',
      label: t('set.general'),
      desc: t('set.generalDesc'),
      rows: [
        {
          kind: 'select',
          label: t('set.language'),
          desc: t('set.languageDesc'),
          value: s.language,
          options: [{ value: 'system', label: t('set.followSystemLang') }, ...LANGS.map((l) => ({ value: l, label: LANG_NAMES[l] }))],
          set: (v) => patch({ language: v as LangSetting }),
        },
        {
          kind: 'select',
          label: t('set.theme'),
          desc: t('set.themeDesc'),
          value: s.theme,
          options: [
            { value: 'system', label: t('set.followSystem') },
            { value: 'light', label: t('set.light') },
            { value: 'dark', label: t('set.dark') },
          ],
          set: (v) => patch({ theme: v as SettingsShape['theme'] }),
        },
        { kind: 'toggle', label: t('set.launch'), desc: t('set.launchDesc', { os }), value: s.launchAtLogin, set: (v) => patch({ launchAtLogin: v }) },
        {
          kind: 'select',
          label: t('set.defaultView'),
          desc: t('set.defaultViewDesc'),
          value: s.defaultView,
          options: [
            { value: 'split', label: t('nav.workspace') },
            { value: 'accounts', label: t('acct.title') },
          ],
          set: (v) => patch({ defaultView: v as SettingsShape['defaultView'] }),
        },
        {
          kind: 'select',
          label: t('set.sendKey'),
          desc: t('set.sendKeyDesc'),
          value: s.sendKey,
          options: Object.entries(SEND_KEYS).map(([value, keys]) => ({ value, label: keys.join(' + ') })),
          set: (v) => patch({ sendKey: v as SettingsShape['sendKey'] }),
        },
        {
          kind: 'select',
          label: t('set.tray'),
          desc: t('set.trayDesc'),
          value: s.trayIcon,
          options: [
            { value: 'faceAndPercent', label: t('set.trayBoth') },
            { value: 'face', label: t('set.trayFace') },
            { value: 'percent', label: t('set.trayPercent') },
          ],
          set: (v) => patch({ trayIcon: v as SettingsShape['trayIcon'] }),
        },
        {
          kind: 'select',
          label: t('set.clock'),
          desc: t('set.clockDesc'),
          value: s.clock,
          options: [
            { value: '24h', label: t('set.clock24') },
            { value: '12h', label: t('set.clock12') },
          ],
          set: (v) => patch({ clock: v as SettingsShape['clock'] }),
        },
      ],
    },
    accounts: {
      id: 'accounts',
      label: t('set.accounts'),
      desc: t('set.accountsDesc'),
      extra: {
        searchText: [t('quota.prices'), t('quota.priceHelp'), t('quota.model'), t('quota.input'), t('quota.output'), t('quota.cacheWrite'), t('quota.cacheRead')].join(' '),
        content: <PriceEditor prices={s.prices} save={(prices) => patch({ prices })} />,
      },
      rows: [
        { kind: 'toggle', label: 'OpenAI Codex', desc: connected('codex'), value: s.providers.codex, set: (v) => patch({ providers: { codex: v } }) },
        { kind: 'toggle', label: 'Anthropic Claude', desc: connected('claude'), value: s.providers.claude, set: (v) => patch({ providers: { claude: v } }) },
        { kind: 'toggle', label: 'Google Antigravity', desc: connected('antigravity'), value: s.providers.antigravity, set: (v) => patch({ providers: { antigravity: v } }) },
        { kind: 'button', label: t('acct.add'), desc: t('set.addDesc'), action: `+ ${t('acct.add')}`, primary: true, onClick: () => setAdding(true) },
        { kind: 'toggle', label: t('set.vault'), desc: t('set.vaultDesc'), value: s.credentialVault, set: (v) => patch({ credentialVault: v }) },
        {
          kind: 'select',
          label: t('set.quotaRefresh'),
          desc: t('set.quotaRefreshDesc'),
          value: String(s.refresh.quota),
          options: [{ value: 'adaptive', label: t('set.adaptive') }, ...minutes([1, 2, 5, 15, 30]).map((o) => ({ ...o, value: String(Number(o.value) * 60) }))],
          set: (v) => patch({ refresh: { quota: (v === 'adaptive' ? v : Number(v)) as QuotaRefresh } }),
        },
      ],
    },
    sessions: {
      id: 'sessions',
      label: t('set.sessions'),
      desc: t('set.sessionsDesc'),
      rows: [
        { kind: 'newSessionModel', label: t('agents.newSessionModel') },
        { kind: 'delegateModel', label: t('agents.delegateModel') },
        { kind: 'toggle', label: t('set.delegate'), desc: t('set.delegateDesc'), value: s.autoDelegate, set: (v) => patch({ autoDelegate: v }) },
        {
          kind: 'text',
          label: t('set.claudeRoots'),
          desc: t('set.claudeRootsDesc'),
          value: s.sessions.extraClaudeRoots.join(', '),
          placeholder: '~/.claude/projects',
          set: (v) => patch({ sessions: { extraClaudeRoots: splitList(v) } }),
        },
        {
          kind: 'text',
          label: t('set.codexRoots'),
          desc: t('set.codexRootsDesc'),
          value: s.sessions.extraCodexRoots.join(', '),
          placeholder: '~/.codex/sessions',
          set: (v) => patch({ sessions: { extraCodexRoots: splitList(v) } }),
        },
        { kind: 'text', label: t('set.claudePath'), desc: t('set.pathDesc'), value: s.sessions.claudePath ?? '', placeholder: t('set.auto'), set: (v) => patch({ sessions: { claudePath: v.trim() || null } }) },
        { kind: 'text', label: t('set.codexPath'), desc: t('set.pathDesc'), value: s.sessions.codexPath ?? '', placeholder: t('set.auto'), set: (v) => patch({ sessions: { codexPath: v.trim() || null } }) },
        { kind: 'select', label: t('set.stale'), desc: t('set.staleDesc'), value: String(s.sessions.staleMinutes), options: minutes([15, 30, 60]), set: (v) => patch({ sessions: { staleMinutes: Number(v) } }) },
        { kind: 'toggle', label: t('set.probe'), desc: t('set.probeDesc'), value: s.sessions.processProbe, set: (v) => patch({ sessions: { processProbe: v } }) },
        { kind: 'toggle', label: t('set.keepAwake'), desc: t('set.keepAwakeDesc'), value: s.sessions.keepAwake, set: (v) => patch({ sessions: { keepAwake: v } }) },
        { kind: 'toggle', label: t('set.suggest'), desc: t('set.suggestDesc'), value: s.sessions.promptSuggestions !== false, set: (v) => patch({ sessions: { promptSuggestions: v } }) },
        { kind: 'toggle', label: t('profile.auto'), desc: t('profile.autoDesc'), value: s.sessions.autoContinueOtherAccount === true, set: (v) => patch({ sessions: { autoContinueOtherAccount: v } }) },
        { kind: 'toggle', label: t('set.restore'), desc: t('set.restoreDesc'), value: s.sessions.restoreLayout, set: (v) => patch({ sessions: { restoreLayout: v } }) },
        {
          kind: 'toggle', label: t('ctx.setAuto'), desc: t('ctx.setAutoDesc'), value: s.sessions.autoCompact !== false,
          disabled: compactOptions.length === 0 && s.sessions.autoCompact === false,
          set: (autoCompact) => patch({ sessions: {
            autoCompact,
            ...(autoCompact && !compactOptions.includes(compactMinutes) && { compactIdleMinutes: compactOptions[compactOptions.length - 1] }),
          } }),
        },
        { kind: 'select', label: t('ctx.setMinutes'), value: String(compactMinutes), disabled: compactOptions.length === 0, options: minutes(compactOptions.length ? compactOptions : [compactMinutes]), set: (v) => patch({ sessions: { compactIdleMinutes: Number(v) } }) },
        {
          kind: 'select',
          label: t('ctx.setTokens'),
          value: String(s.sessions.compactMinTokens ?? 200000),
          options: [100000, 150000, 200000, 300000, 500000].map((n) => ({ value: String(n), label: `${n / 1000}k` })),
          set: (v) => patch({ sessions: { compactMinTokens: Number(v) } }),
        },
      ],
    },
    notify: {
      id: 'notify',
      label: t('set.notify'),
      desc: t('set.notifyDesc'),
      extra: {
        searchText: [t('quota.threshold'), t('quota.thresholdHelp')].join(' '),
        content: <ThresholdEditor levels={s.notifications.limitLowLevels} save={(limitLowLevels) => patch({ notifications: { limitLowLevels } })} />,
      },
      rows: [
        { kind: 'toggle', label: t('status.needs'), desc: t('set.nNeedsDesc'), value: s.notifications.needsInput, set: (v) => patch({ notifications: { needsInput: v } }) },
        { kind: 'toggle', label: t('status.failed'), desc: t('set.nFailedDesc'), value: s.notifications.failed, set: (v) => patch({ notifications: { failed: v } }) },
        { kind: 'toggle', label: t('status.done'), desc: t('set.nDoneDesc'), value: s.notifications.done, set: (v) => patch({ notifications: { done: v } }) },
        { kind: 'toggle', label: t('set.nLimit'), desc: s.notifications.limitLowLevels.length ? t('set.nLimitDesc', { levels: s.notifications.limitLowLevels.map(n => n + '%').join(', ') }) : t('set.nLimitEmpty'), value: s.notifications.limitLow, set: (v) => patch({ notifications: { limitLow: v } }) },
        { kind: 'toggle', label: t('set.nBank'), desc: t('set.nBankDesc'), value: s.notifications.bankedExpiry, set: (v) => patch({ notifications: { bankedExpiry: v } }) },
        { kind: 'toggle', label: t('set.nRenewal'), desc: t('set.nRenewalDesc'), value: s.notifications.renewal, set: (v) => patch({ notifications: { renewal: v } }) },
        { kind: 'toggle', label: t('set.nForecast'), desc: t('set.nForecastDesc'), value: s.notifications.codexForecast, set: (v) => patch({ notifications: { codexForecast: v } }) },
        { kind: 'toggle', label: t('set.nReset'), desc: t('set.nResetDesc'), value: s.notifications.resetCountdown, set: (v) => patch({ notifications: { resetCountdown: v } }) },
        { kind: 'toggle', label: t('set.nEvaporate'), desc: t('set.nEvaporateDesc'), value: s.notifications.quotaEvaporation, set: (v) => patch({ notifications: { quotaEvaporation: v } }) },
        { kind: 'toggle', label: t('set.quiet'), desc: t('set.quietDesc'), value: s.notifications.quietHours.enabled, set: (v) => patch({ notifications: { quietHours: { enabled: v } } }) },
        {
          kind: 'time',
          label: t('set.quietHours'),
          start: s.notifications.quietHours.start,
          end: s.notifications.quietHours.end,
          disabled: !s.notifications.quietHours.enabled,
          set: (start, end) => patch({ notifications: { quietHours: { start, end } } }),
        },
        ...outsideRows,
      ],
    },
    phone: {
      id: 'phone',
      label: t('phone.title'),
      desc: `${t('mobile.experimental')} · ${t('phone.desc')}`,
      note: t('phone.note'),
      rows: s.privacy.localSessionsOnly
        ? [{ kind: 'info', label: t('set.localSessionsOnly'), value: `${t('set.localPhonePaused')} · ${t('set.localPhoneShared', { n: s.phoneSessions?.length ?? 0 })}` }, ...phoneRows]
        : phoneRows,
      extra: {
        searchText: [t('preview.title'), t('preview.settingsDesc'), t('preview.port'), 'localhost', ...offer ? [t('phone.qrAlt'), t('phone.linkHint'), t('phone.pair'), t('phone.pairDesc')] : []].join(' '),
        content: <>
          {phoneQr}
          <div className="card settings-card preview-card">
            <h2>{t('preview.title')}</h2>
            <p className="muted small">{t('preview.settingsDesc')}</p>
            <PreviewPanel />
          </div>
        </>,
      },
    },
    privacy: {
      id: 'privacy',
      label: t('set.privacy'),
      desc: t('set.privacyDesc'),
      note: t('set.privacyNote'),
      rows: [
        { kind: 'toggle', label: t('set.localSessionsOnly'), desc: t('set.localSessionsDesc'), value: s.privacy.localSessionsOnly, set: (v) => patch({ privacy: { localSessionsOnly: v } }) },
        { kind: 'toggle', label: t('set.artifactsLocal'), desc: t(s.privacy.localSessionsOnly ? 'set.byLocalMode' : 'set.artifactsLocalDesc'), value: s.privacy.localSessionsOnly || Boolean(s.privacy.artifactsLocal), disabled: s.privacy.localSessionsOnly, set: (v) => patch({ privacy: { artifactsLocal: v } }) },
        { kind: 'toggle', label: t('set.resetNews'), desc: t(s.privacy.localSessionsOnly ? 'set.offInLocalMode' : 'set.resetNewsDesc'), value: s.privacy.resetNews && !s.privacy.localSessionsOnly, disabled: s.privacy.localSessionsOnly, set: (v) => patch({ privacy: { resetNews: v } }) },
        { kind: 'toggle', label: t('set.mask'), desc: t('set.maskDesc'), value: s.privacy.mask, set: (v) => patch({ privacy: { mask: v } }) },
        { kind: 'toggle', label: t('set.redact'), desc: t('set.redactDesc'), value: s.privacy.redactSecrets, set: (v) => patch({ privacy: { redactSecrets: v } }) },
        { kind: 'button', label: t('set.dataDir'), desc: meta?.dataDir ?? t('set.dataDirDesc'), action: copied ? t('set.copied') : t('set.copyPath'), onClick: copyDataDir },
      ],
    },
    shortcuts: {
      id: 'shortcuts',
      label: t('set.shortcuts'),
      desc: t('set.shortcutsDesc'),
      rows: [
        { kind: 'info', mono: true, label: t('set.scSearch'), value: `${MOD} + K` },
        { kind: 'info', mono: true, label: t('palette.title'), value: `${MOD} + Shift + P` },
        { kind: 'info', mono: true, label: t('set.scSplit'), value: `${MOD} + \\` },
        { kind: 'info', mono: true, label: t('set.scNeeds'), value: `${nextNeedsKeys.join(' + ')} (${MOD} + Shift + U)` },
        { kind: 'info', mono: true, label: t('set.scFocus'), value: `${MOD} + 1 – 9` },
        { kind: 'info', mono: true, label: t('set.scClose'), value: `${MOD} + W` },
        { kind: 'info', mono: true, label: t('set.scEsc'), value: 'Esc' },
      ],
    },
    updates: {
      id: 'updates',
      label: t('set.updates'),
      desc: t('set.updatesDesc'),
      rows: [
        { kind: 'toggle', label: t('set.autoUpdate'), desc: t('set.autoUpdateDesc'), value: s.updates.auto, set: (v) => patch({ updates: { auto: v } }) },
        ...(ready ? [{ kind: 'button', label: t(ready.phase === 'failed' ? 'set.updateFailed' : 'set.updateReady', { v: ready.version }),
          action: t(ready.phase === 'installing' ? 'set.updateInstalling' : 'set.updateRestart'), primary: true,
          disabled: ready.phase === 'installing', onClick: appUpdate.start } as Row] : []),
        { kind: 'button', label: t('set.checkNow'), desc: update ?? t('set.currentVersion', { v: version }), action: t('set.checkAction'), onClick: checkUpdates },
      ],
    },
    labs: {
      id: 'labs',
      label: t('set.labs'),
      desc: t('set.labsDesc'),
      rows: [
        { kind: 'toggle', label: t('mobile.title'), desc: t('set.labPhoneDesc'), value: phoneLab, set: (v) => patch({ labs: { phone: v } }) },
        ...(phoneLab ? [{ kind: 'button', label: t('set.labPhoneOpen'), desc: t('set.labPhoneOpenDesc'), action: t('set.open'), primary: true, onClick: () => { location.hash = '#/mobile'; } } as Row] : []),
      ],
    },
    about: {
      id: 'about',
      label: t('set.about'),
      desc: t('set.aboutDesc'),
      rows: [
        { kind: 'info', label: t('set.version'), value: `SeeAgents ${version}` },
        { kind: 'info', label: t('set.license'), value: 'MIT' },
        { kind: 'button', label: t('set.diagnostics'), desc: t('set.diagnosticsDesc'), action: t('set.export'), onClick: exportDiagnostics },
      ],
    },
  };

  // Paired phones store display/workspace preferences locally. Desktop-only
  // runtime settings and management requests would otherwise appear to succeed
  // in the phone UI while never reaching the desktop.
  const sectionIds: readonly SectionId[] = phone ? ['general', 'privacy', 'shortcuts', 'about'] : SECTION_IDS.filter(id => id !== 'phone' || phoneLab);
  if (phone) {
    const localGeneral = new Set([t('set.language'), t('set.theme'), t('set.sendKey'), t('set.clock')]);
    sections.general.rows = sections.general.rows.filter(row => localGeneral.has(row.label));
    sections.privacy.rows = sections.privacy.rows.filter(row => row.label === t('set.mask'));
    sections.privacy.note = undefined;
  }
  // Phone settings appear with the switch under Labs.
  const selectedTab = sectionIds.includes(tab) ? tab : tab === 'phone' && !phone ? 'labs' : 'general';
  const CategoryIcon = SECTION_ICONS[selectedTab];
  const q = query.trim().toLowerCase();
  const selectSection = (id: SectionId) => { setTab(id); setQuery(''); };
  const terms = q.split(/\s+/);
  const shown: Section[] = q
    ? sectionIds.map((id) => sections[id])
        .map((sec) => {
          const matches = (text: string) => matchesSetting(terms, sec.label, text);
          return { ...sec, rows: sec.rows.filter(row => matches(`${row.label} ${row.desc ?? ''}`)),
            extra: sec.extra && matches(sec.extra.searchText) ? sec.extra : undefined };
        })
        .filter((sec) => sec.rows.length > 0 || sec.extra)
    : [sections[selectedTab]];

  return (
    <div className="settings">
      <nav className="settings-nav" aria-label={t('set.menu')}>
        <div className="settings-brand">
          <Gear size={18} aria-hidden="true" />
          <span className="settings-title">{t('nav.settings')}</span>
          <span className="grow" />
          <a href="#/" className="icon-btn" aria-label={t('common.close')} title={t('common.close')}>
            <X size={16} aria-hidden="true" />
          </a>
        </div>
        <input className="input" type="search" placeholder={t('set.search')} aria-label={t('set.search')} value={query} onChange={(e) => setQuery(e.target.value)} />
        <div className="settings-category">
          <CategoryIcon size={15} aria-hidden="true" />
          <select className="input" aria-label={t('set.menu')} value={q ? '' : selectedTab}
            onChange={event => selectSection(event.target.value as SectionId)}>
            {q && <option value="" disabled>{t('set.menu')}</option>}
            {sectionIds.map(id => <option key={id} value={id}>{sections[id].label}</option>)}
          </select>
        </div>
        <div className="settings-tabs">
          {sectionIds.map((id) => {
            const Icon = SECTION_ICONS[id];
            return <button
              key={id}
              type="button"
              aria-current={!q && id === selectedTab ? 'page' : undefined}
              onClick={() => selectSection(id)}
            >
              <Icon size={15} aria-hidden="true" />{sections[id].label}
            </button>;
          })}
        </div>
      </nav>
      <main id="main" className="settings-main">
        <UpdateConfirm state={appUpdate} />
        {(phoneError || (phoneLab && tab === 'phone' && remoteError)) && <p className="inline-error" role="alert">{phoneError ?? t('common.failed', { msg: remoteError ?? '' })}</p>}
        {saveError && (
          <p className="inline-error" role="alert">
            {saveError === NOT_APPLIED ? t('set.notApplied') : t('set.saveError', { msg: saveError })}
          </p>
        )}
        {shown.length === 0 && <p className="muted">{t('set.noMatch', { q: query.trim() })}</p>}
        {shown.map((sec) => (
          <section key={sec.id} aria-labelledby={`sec-${sec.id}`}>
            <div className="settings-head">
              <h1 id={`sec-${sec.id}`}>{sec.label}</h1>
              {sec.desc && <p className="muted">{sec.desc}</p>}
            </div>
            {sec.rows.length > 0 && <div className="card settings-card">
              {sec.rows.map((row, i) => (
                <div key={`${i}-${row.label}`} className="settings-row">
                  <div className="settings-label">
                    <span>{row.label}</span>
                    {row.desc && <span className="muted small">{row.desc}</span>}
                  </div>
                  <RowControl row={row} />
                </div>
              ))}
            </div>}
            {sec.extra?.content}
            {sec.note && <p className="muted settings-note">{sec.note}</p>}
          </section>
        ))}
      </main>
      {adding && <AddAccountDialog onClose={() => setAdding(false)} />}
    </div>
  );
}
