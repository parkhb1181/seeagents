import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import type { ReactElement } from 'react';
import { api, ApiError } from '../api';
import { translate } from '../i18n';
import * as phone from '../lib/phone';
import * as app from '../state/app';
import { DEFAULT_SETTINGS } from '../state/defaults';
import { previewLink, previewTarget, typedPort } from '../lib/previews';
import type { PreviewOverview, PreviewTicket } from '../types';
import { Markdown } from './Markdown';
import { PortLinks } from './PortLinks';
import { PhonePreviewDialog, PreviewPanel } from './Previews';
import { LinkButtons } from './TranscriptBlocks';

vi.mock('react-dom', async original => ({ ...await original<object>(), createPortal: (node: unknown) => node }));

const t = (key: Parameters<typeof translate>[1], params?: Parameters<typeof translate>[2]) => translate('en', key, params);
const URL_ = 'http://localhost:4801/a/b?c=1&d=2#e';
let view: ReactTestRenderer | undefined;
let tickets = 0;

beforeEach(() => {
  tickets = 0;
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', Object.assign(new EventTarget(), { open: vi.fn(() => ({})) }));
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false, activeElement: null, body: {}, getElementById: () => null }));
});
afterEach(async () => {
  await act(async () => view?.unmount());
  view = undefined;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const show = (node: ReactElement) => act(async () => { view = create(node); });
const text = () => JSON.stringify(view!.toJSON());
const links = () => view!.root.findAll(n => n.type === 'a' && n.props.className === 'btn btn-primary');
const button = (label: string) => view!.root.findAll(n => n.type === 'button' && n.props.children === label)[0];
const ticket = (over: Partial<PreviewTicket> = {}) => vi.spyOn(api, 'previewTicket').mockImplementation(async port => ({
  port, ends_at: '', ticket: `t${++tickets}`,
  addresses: [{ kind: 'tailnet', address: '100.64.0.10:48101' }, { kind: 'lan', address: '192.168.0.10:48101' }], ...over,
}));
const overview = (over: Partial<PreviewOverview> = {}): PreviewOverview => ({
  phone_access: true, phones: 1, kinds: ['tailnet'], lan_blocked: false, max: 10, previews: [], ...over,
});

it('reads the port and keeps path, query and hash', () => {
  expect(previewTarget(URL_)).toEqual({ port: 4801, path: '/a/b?c=1&d=2#e' });
  expect(previewTarget('http://[::1]:3000')).toEqual({ port: 3000, path: '/' });
  expect(previewTarget('https://example.org:4801/')).toBeNull();
  expect(new URL(previewLink('100.64.0.10:48101', 'a+b', '/a?c=1#e')).searchParams.get('to')).toBe('/a?c=1#e');
  expect(['4801', ':4801', 'localhost:4801', URL_].map(typedPort)).toEqual([4801, 4801, 4801, 4801]);
  expect(['', '0', '70000', 'abc', 'example.org:4801'].map(typedPort)).toEqual([null, null, null, null, null]);
});

it('opens localhost links as before on the computer', async () => {
  vi.spyOn(api, 'openUrl').mockResolvedValue({ ok: true });
  const asked = ticket();
  await show(<LinkButtons text={URL_} />);
  await act(async () => view!.root.findByType('button').props.onClick());
  expect(api.openUrl).toHaveBeenCalledWith(URL_);
  expect(asked).not.toHaveBeenCalled();
});

it('offers a real link per address on the phone, from the buttons and from the text', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  const asked = ticket();
  await show(<LinkButtons text={URL_} />);
  await act(async () => view!.root.findByType('button').props.onClick());
  expect(asked).toHaveBeenCalledWith(4801);
  expect(links().map(a => a.props.href)).toEqual([
    previewLink('100.64.0.10:48101', 't1', '/a/b?c=1&d=2#e'), previewLink('192.168.0.10:48101', 't1', '/a/b?c=1&d=2#e'),
  ]);
  for (const a of links()) expect(a.props).toMatchObject({ target: '_blank', rel: 'noopener noreferrer' });
  expect(text()).toContain('Tailscale');
  expect(text()).toContain(t('preview.lan'));
  expect(text()).toContain(t('preview.reach'));
  expect(window.open).not.toHaveBeenCalled();
  await act(async () => view!.unmount());

  await show(<Markdown text={`See [the app](${URL_}) and [docs](https://example.org/)`} />);
  const [app, docs] = view!.root.findAllByType('a');
  const event = { preventDefault: vi.fn() };
  await act(async () => docs.props.onClick(event));
  expect(event.preventDefault).not.toHaveBeenCalled();
  await act(async () => app.props.onClick(event));
  expect(event.preventDefault).toHaveBeenCalled();
  expect(links()).toHaveLength(2);
});

it('renews a spent or old ticket by itself', async () => {
  const asked = ticket();
  await show(<PhonePreviewDialog url={URL_} onClose={vi.fn()} />);
  const current = () => new URL(links()[0].props.href).searchParams.get('ticket');
  expect(current()).toBe('t1');
  await act(async () => { links()[0].props.onClick(); await vi.advanceTimersByTimeAsync(1); });
  expect(current()).toBe('t2');
  await act(async () => { await vi.advanceTimersByTimeAsync(46_000); });
  expect(current()).toBe('t3');
  // Not in the background, and an old one is not offered while the new one is on its way.
  Object.assign(document, { hidden: true });
  await act(async () => { await vi.advanceTimersByTimeAsync(300_000); });
  expect(asked).toHaveBeenCalledTimes(3);
  let answer!: (value: PreviewTicket) => void;
  asked.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  Object.assign(document, { hidden: false });
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(links()).toHaveLength(0);
  await act(async () => answer({ port: 4801, ends_at: '', ticket: 'new', addresses: [{ kind: 'lan', address: '192.168.0.10:48101' }] }));
  expect(current()).toBe('new');
});

it('says why a page cannot open on the phone, and tries again', async () => {
  const asked = vi.spyOn(api, 'previewTicket');
  for (const [status, code, words] of [
    [404, 'preview_not_allowed', t('preview.phoneNotAllowed', { port: 4801 })],
    [403, 'not_allowed', t('preview.phoneOld')],
  ] as const) {
    asked.mockRejectedValueOnce(new ApiError(status, code));
    await show(<PhonePreviewDialog url={URL_} onClose={vi.fn()} />);
    expect(text()).toContain(words);
    expect(text()).toContain(t('preview.reach'));
    expect(links()).toHaveLength(0);
    await act(async () => view!.unmount());
  }
  asked.mockResolvedValueOnce({ port: 4801, ends_at: '', ticket: 'x', addresses: [] });
  await show(<PhonePreviewDialog url={URL_} onClose={vi.fn()} />);
  expect(text()).toContain(t('preview.phoneNoAddress'));
  ticket();
  await act(async () => button(t('common.retry')).props.onClick());
  expect(links()).toHaveLength(2);
});

it('allows a typed port for the chosen time, lists it and ends it', async () => {
  vi.spyOn(api, 'getPreviews').mockResolvedValue(overview());
  const open = overview({ previews: [{ port: 4801, ends_at: new Date(Date.now() + 8 * 3_600_000).toISOString(), addresses: [{ kind: 'tailnet', address: '100.64.0.10:48101' }] }] });
  const allow = vi.spyOn(api, 'allowPreview').mockResolvedValue(open);
  const end = vi.spyOn(api, 'endPreview').mockResolvedValue(overview());
  await show(<PreviewPanel />);
  expect(text()).toContain(t('preview.warn'));
  const submit = () => act(async () => view!.root.findByType('form').props.onSubmit({ preventDefault: vi.fn() }));
  await submit();
  expect(allow).not.toHaveBeenCalled();
  const input = (match: (p: Record<string, unknown>) => boolean) => view!.root.findAllByType('input').find(i => match(i.props))!;
  expect(view!.root.findAllByType('input').filter(i => i.props.type === 'radio').map(i => i.props.checked)).toEqual([true, false, false]);
  await act(async () => input(p => p.inputMode === 'numeric').props.onChange({ target: { value: ':4801' } }));
  await act(async () => view!.root.findAllByType('input').filter(i => i.props.type === 'radio')[1].props.onChange());
  await submit();
  expect(allow).toHaveBeenCalledWith(4801, 8);
  expect(text()).toContain('100.64.0.10:48101');
  expect(text()).toContain(t('preview.renew'));
  await act(async () => button(t('preview.end')).props.onClick());
  expect(end).toHaveBeenCalledWith(4801);
  expect(text()).not.toContain('100.64.0.10:48101');
});

it('says what to turn on, and what was refused', async () => {
  const get = vi.spyOn(api, 'getPreviews');
  for (const [state, words, blocked] of [
    [{ phone_access: false, phones: 0, kinds: [] }, t('preview.needAccess'), true],
    [{ phones: 0 }, t('preview.needPhone'), true],
    // It can be allowed before the network is there.
    [{ kinds: [] }, t('preview.needAddress'), false],
    [{ kinds: [], lan_blocked: true }, t('preview.lanBlocked'), false],
  ] as const) {
    get.mockResolvedValue(overview(state as Partial<PreviewOverview>));
    await show(<PreviewPanel ports={[4801]} />);
    expect(text()).toContain(words);
    expect(button(t('preview.allow')).props.disabled).toBe(blocked);
    await act(async () => view!.unmount());
  }
  get.mockResolvedValue(overview());
  vi.spyOn(api, 'allowPreview').mockRejectedValue(new ApiError(409, 'preview_port_refused'));
  await show(<PreviewPanel ports={[4801]} />);
  await act(async () => view!.root.findByType('form').props.onSubmit({ preventDefault: vi.fn() }));
  expect(text()).toContain(t('preview.errPort'));
});

it('offers the ports of a session to a phone only with the phone experiment on', async () => {
  const lab = vi.spyOn(app, 'useSettings');
  const settings = (phone: boolean | null) => ({ settings: { ...DEFAULT_SETTINGS, labs: { phone } } }) as unknown as ReturnType<typeof app.useSettings>;
  lab.mockReturnValue(settings(null));
  vi.spyOn(api, 'getPorts').mockResolvedValue([{ port: 4801, pid: 1, command: 'node', cwd: '/w/app', local_only: true }]);
  vi.spyOn(api, 'getPreviews').mockResolvedValue(overview());
  await show(<PortLinks cwd="/w/app" />);
  expect(view!.root.findAllByProps({ 'aria-label': t('preview.menu') })).toHaveLength(0);
  await act(async () => view!.unmount());
  lab.mockReturnValue(settings(true));
  await show(<PortLinks cwd="/w/app" />);
  await act(async () => view!.root.findByProps({ 'aria-label': t('preview.menu') }).props.onClick());
  expect(text()).toContain(t('preview.title'));
  expect(text()).toContain(t('preview.warn'));
});
