// In-browser stand-in for the backend, used only in mock mode (loaded lazily, never in a normal build path).
import { ApiError } from '../api';
import { deepMerge } from '../lib/poll';
import type { DeepPartial, OAuthSessionView, PairingOffer, ProviderKind, PublicAccount, RemoteStatus, Settings } from '../types';
import {
  DEFAULT_SETTINGS,
  META,
  buildAccounts,
  buildBoard,
  buildDashboard,
  findSession,
  sessionEvents,
  subagentEvents,
} from './fixtures';

const params = typeof location === 'undefined' ? new URLSearchParams() : new URLSearchParams(location.search);
/** `?mock=1&empty=1` shows first-run; `&down=1` simulates an unreachable backend. */
const EMPTY = params.get('empty') === '1';
const DOWN = params.get('down') === '1';

let settings: Settings = DEFAULT_SETTINGS;
let accounts: PublicAccount[] = EMPTY ? [] : buildAccounts();
const oauth = new Map<string, { view: OAuthSessionView; polls: number }>();

// Phone access: an in-memory stand-in with one fake phone after the first QR.
let remote: RemoteStatus = { enabled: false, address: null, offer_expires_at: null, devices: [], max_devices: 5 };
function mockRemote(method: string, seg: string[]): unknown {
  if (seg[1] === 'pair') {
    const expires = new Date(Date.now() + 5 * 60_000).toISOString();
    remote = {
      ...remote,
      enabled: true,
      address: '192.168.0.10:4748',
      offer_expires_at: expires,
      devices: remote.devices.length ? remote.devices : [{ id: 'p1', name: 'iPhone', paired_at: new Date().toISOString(), last_seen: null }],
    };
    const qr = '<svg xmlns="http://www.w3.org/2000/svg" width="240" height="240"><rect width="240" height="240" fill="#fff"/><rect x="20" y="20" width="60" height="60"/><rect x="160" y="20" width="60" height="60"/><rect x="20" y="160" width="60" height="60"/></svg>';
    const offer: PairingOffer = { url: 'http://192.168.0.10:4748/m#pair=demo', qr_svg: qr, address: remote.address ?? '', expires_at: expires };
    return offer;
  }
  if (seg[1] === 'disable') remote = { ...remote, enabled: false, address: null, offer_expires_at: null, devices: [] };
  if (seg[1] === 'devices' && method === 'DELETE') remote = { ...remote, devices: remote.devices.filter((d) => d.id !== seg[2]) };
  return remote;
}

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));
const notFound = () => new ApiError(404, 'not found');

export async function mockRequest(method: string, fullPath: string, body: unknown): Promise<unknown> {
  await delay(60 + Math.random() * 120);
  if (DOWN) throw new ApiError(0, 'mock: backend unreachable');
  const [path, query = ''] = fullPath.split('?');
  const q = new URLSearchParams(query);
  const lang = q.get('lang') ?? 'en';
  const seg = path.replace(/^\/api\//, '').split('/').map(decodeURIComponent);
  const dashboard = () => buildDashboard(accounts, lang);
  const data = (body ?? {}) as Record<string, unknown>;

  if (seg[0] === 'board') {
    const board = buildBoard();
    return EMPTY ? { ...board, groups: { running: [], needs: [], failed: [], stopped: [], done: [] }, hidden_done: 0 } : board;
  }
  if (seg[0] === 'meta') return META;
  if (seg[0] === 'remote') return mockRemote(method, seg);
  if (seg[0] === 'settings') {
    if (method === 'PATCH') settings = deepMerge(settings, body as DeepPartial<Settings>);
    return settings;
  }
  if (seg[0] === 'dashboard' || seg[0] === 'refresh') return dashboard();
  if (seg[0] === 'discover') {
    const added = accounts.length === 0 ? 4 : 0;
    if (added) accounts = buildAccounts();
    return { added, updated: added ? 0 : accounts.length, dashboard: dashboard() };
  }
  if (seg[0] === 'news') return dashboard().news;
  if (seg[0] === 'update') {
    return {
      current_version: META.version,
      current_commit: 'demo',
      latest_version: META.version,
      latest_commit: 'demo',
      update_available: false,
      update_kind: null,
      release_notes: null,
      release_url: null,
      download_url: null,
      install_mode: 'binary',
      can_self_update: false,
      repo_dir: null,
      prefs: { auto_check: true, auto_install_releases: true },
      updating: false,
      progress: null,
      last_error: null,
      checked_at: new Date().toISOString(),
    };
  }
  if (seg[0] === 'accounts') {
    if (method === 'POST' && seg.length === 1) {
      const base = buildAccounts()[0];
      const id = `demo-account-manual-${accounts.length + 1}`;
      const provider = data.provider as ProviderKind;
      accounts = [
        ...accounts,
        {
          ...base,
          id,
          provider,
          provider_name: provider.charAt(0).toUpperCase() + provider.slice(1),
          source: 'manual',
          label: String(data.label ?? 'Demo'),
          plan: (data.plan as string) ?? null,
          email: null,
          banked_resets: [],
          windows: [],
        },
      ];
      return { id };
    }
    const at = accounts.findIndex((a) => a.id === seg[1]);
    if (at < 0) throw notFound();
    if (seg[2] === 'refresh') return dashboard();
    if (method === 'PATCH') {
      accounts = accounts.map((a, i) => (i === at ? { ...a, ...(data as Partial<PublicAccount>) } : a));
      return undefined;
    }
    if (method === 'DELETE') {
      accounts = accounts.filter((_, i) => i !== at);
      return undefined;
    }
  }
  if (seg[0] === 'oauth') {
    if (seg[1] === 'start') {
      const id = `demo-oauth-${oauth.size + 1}`;
      const provider = data.provider as ProviderKind;
      const view: OAuthSessionView = {
        id,
        provider,
        workflow: provider === 'claude' ? 'manual_code' : 'browser_callback',
        auth_url: 'https://example.invalid/demo-sign-in',
        status: 'waiting',
        account_id: null,
        error: null,
      };
      oauth.set(id, { view, polls: 0 });
      return view;
    }
    const entry = oauth.get(seg[2]);
    if (!entry) throw notFound();
    const complete = () => {
      entry.view = { ...entry.view, status: 'completed', account_id: accounts[0]?.id ?? 'demo-account-1' };
      if (accounts.length === 0) accounts = buildAccounts().slice(0, 1);
    };
    if (seg[3] === 'open') return { ok: true };
    if (seg[3] === 'code') {
      complete();
      return { account_id: entry.view.account_id, label: 'Demo' };
    }
    entry.polls += 1;
    if (entry.view.workflow === 'browser_callback' && entry.polls >= 3) complete();
    return entry.view;
  }
  if (seg[0] === 'app') return { ok: true };
  if (seg[0] === 'sessions') {
    if (seg[1] === 'focus') {
      const m = findSession(String(data.provider), String(data.id));
      return { ok: Boolean(m && m.session.writer === 'alive'), method: 'mock' };
    }
    if (seg[1] === 'send') {
      const m = findSession(String(data.provider), String(data.session_id));
      if (!m) throw notFound();
      const running = m.session.status === 'running';
      m.session.managed = true;
      return { ok: true, mode: running ? 'native_cli_queued' : 'native_cli', target: 'mock', auto_sent: true, hint: null };
    }
    if (seg[1] === 'stop') return { ok: true, stopped: true };
    if (seg[1] === 'new') return { ok: true, provider: data.provider, cwd: data.cwd ?? '/demo/projects', hint: null };
    const m = findSession(seg[1], seg[2]);
    if (!m) throw notFound();
    if (seg[3] === 'subagents') {
      const events = subagentEvents(m, seg[4]);
      if (!events) throw notFound();
      return {
        provider: m.session.provider,
        session_id: m.session.id,
        agent_id: seg[4],
        summary: m.session.subagents.find((s) => s.agent_id === seg[4]) ?? null,
        events,
        has_older: false,
      };
    }
    if (seg[3] === 'events') {
      const all = sessionEvents(m);
      const limit = Number(q.get('limit') ?? 400);
      const before = q.get('before');
      const visible = before === null ? all : all.filter((e) => e.offset < Number(before));
      const page = visible.slice(-limit);
      return { events: page, has_older: visible.length > page.length, active_run: Boolean(m.session.managed) };
    }
  }
  throw notFound();
}
