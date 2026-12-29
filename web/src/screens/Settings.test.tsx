import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ThresholdEditor } from '../components/QuotaSettings';
import { DEFAULT_SETTINGS } from '../state/defaults';
import type { AppUpdate } from '../types';
import { Settings, TextRow } from './Settings';

const patch = vi.fn();
const start = vi.fn();
const state = vi.hoisted(() => ({ labs: { phone: null as boolean | null }, update: null as AppUpdate | null }));
vi.mock('../lib/appUpdate', () => ({ useAppUpdate: () => ({ update: state.update, start, asking: null }) }));
vi.mock('../state/app', () => ({
  useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, labs: state.labs }, meta: null, patch, saveError: null }),
  useDashboard: () => ({ data: undefined }),
}));

let view: ReactTestRenderer;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747/#/settings'));
});
afterEach(async () => { await act(async () => view.unmount()); patch.mockReset(); state.labs = { phone: null }; state.update = null; vi.unstubAllGlobals(); });

const field = () => view.root.findByType('input').props;
const type = (value: string) => act(async () => field().onChange({ target: { value } }));

it('keeps a text field being edited when another window changes that setting', async () => {
  const set = vi.fn();
  const row = (value: string) => <TextRow row={{ kind: 'text', label: 'Folder', value, set }} />;
  await act(async () => { view = create(row('a')); });
  await act(async () => view.update(row('b')));
  expect(field().value).toBe('b');
  await type('mine');
  await act(async () => view.update(row('c')));
  expect(field().value).toBe('mine');
  await act(async () => field().onBlur());
  expect(set).toHaveBeenCalledExactlyOnceWith('mine');
  // The saved form of what was typed, and what others save after that.
  await act(async () => view.update(row('Mine')));
  expect(field().value).toBe('Mine');
  // Typed back to how it was: nothing of this window to save over the newer value.
  await type('Mine!');
  await act(async () => view.update(row('d')));
  await type('Mine');
  await act(async () => field().onBlur());
  expect(set).toHaveBeenCalledOnce();
  expect(field().value).toBe('d');
});

it('keeps thresholds being edited when another window changes them', async () => {
  const save = vi.fn();
  const editor = (levels: number[]) => <ThresholdEditor levels={levels} save={save} />;
  await act(async () => { view = create(editor([20, 10])); });
  await act(async () => view.update(editor([30])));
  expect(field().value).toBe('30');
  await type('5,40');
  await act(async () => view.update(editor([25])));
  expect(field().value).toBe('5,40');
  await act(async () => view.root.findByType('form').props.onSubmit({ preventDefault: () => {} }));
  expect(save).toHaveBeenCalledExactlyOnceWith([40, 5]);
  await act(async () => view.update(editor([40, 5])));
  expect(field().value).toBe('40, 5');
});

// Escape that cancels a conversion in an input method, as browsers report it.
const composing = [{ isComposing: true, keyCode: 27 }, { isComposing: false, keyCode: 229 }];

it('stays open while Escape cancels a conversion', async () => {
  await act(async () => { view = create(<Settings />); });
  const escape = (how: object) => act(async () => {
    window.dispatchEvent(Object.assign(new Event('keydown'), { key: 'Escape' }, how));
  });
  for (const how of composing) await escape(how);
  expect(location.hash).toBe('#/settings');
  await escape({ isComposing: false, keyCode: 27 });
  expect(location.hash).toBe('#/');
});

it('keeps the text of a field while Escape cancels a conversion', async () => {
  await act(async () => { view = create(<TextRow row={{ kind: 'text', label: 'Folder', value: 'a', set: vi.fn() }} />); });
  await type('mine');
  const escape = (nativeEvent: object) => act(async () =>
    field().onKeyDown({ key: 'Escape', nativeEvent, preventDefault: vi.fn(), stopPropagation: vi.fn() }));
  for (const how of composing) await escape(how);
  expect(field().value).toBe('mine');
  await escape({ isComposing: false, keyCode: 27 });
  expect(field().value).toBe('a');
});

it('offers a switch for renewal and forecast notices, and none that cannot be turned on', async () => {
  await act(async () => { view = create(<Settings />); });
  const open = (label: string) => act(async () => view.root.findAllByType('button').find(b => b.children.includes(label))!.props.onClick());
  const toggle = (label: string) => view.root.findAll(n => n.type === 'button' && n.props.role === 'switch' && n.props['aria-label'] === label);
  await open('Notifications');
  for (const [label, change] of [['Subscription renewal', { renewal: false }], ['Codex reset forecast', { codexForecast: false }]] as const) {
    expect(toggle(label)).toHaveLength(1);
    expect(toggle(label)[0].props['aria-checked']).toBe(true);
    await act(async () => toggle(label)[0].props.onClick());
    expect(patch).toHaveBeenLastCalledWith({ notifications: change });
  }
  await open('Privacy');
  expect(toggle('Screen-safe mode')).toHaveLength(1);
  expect(toggle('Send anonymous usage statistics')).toHaveLength(0);
});

it('keeps the phone connection under Labs, off until it is turned on', async () => {
  const tabs = () => view.root.findAllByType('button').map(b => b.children.filter(c => typeof c === 'string').join(''));
  const open = (label: string) => act(async () => view.root.findAllByType('button').find(b => b.children.includes(label))!.props.onClick());
  const toggle = (label: string) => view.root.findAll(n => n.type === 'button' && n.props.role === 'switch' && n.props['aria-label'] === label);
  // An old link to the phone settings leads to the switch.
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747/#/settings?tab=phone'));
  await act(async () => { view = create(<Settings />); });
  expect(tabs()).toContain('Labs');
  expect(tabs()).not.toContain('Phone');
  expect(toggle('Phone')[0].props['aria-checked']).toBe(false);
  await act(async () => toggle('Phone')[0].props.onClick());
  expect(patch).toHaveBeenLastCalledWith({ labs: { phone: true } });
  // ntfy and webhooks work without a phone; their settings are with the notifications.
  await open('Notifications');
  expect(view.root.findAllByProps({ 'aria-label': 'Also notify through' }).length).toBeGreaterThan(0);
  expect(toggle('Phone notification: a session failed')).toHaveLength(0);
  state.labs = { phone: true };
  await act(async () => view.update(<Settings />));
  expect(tabs()).toContain('Phone');
  expect(toggle('Phone notification: a session failed')).toHaveLength(1);
});

it('offers the restart under Updates once a new version is downloaded', async () => {
  const row = () => view.root.findAllByProps({ className: 'btn btn-primary' });
  await act(async () => { view = create(<Settings />); });
  const updates = () => view.root.findByProps({ className: 'settings-tabs' }).findAllByType('button').find(b => b.children.includes('Updates'))!;
  await act(async () => updates().props.onClick());
  expect(row()).toHaveLength(0);
  state.update = { version: '9.9.9', phase: 'ready', sessions: 0, terminals: 0 };
  await act(async () => view.update(<Settings />));
  expect(row()).toHaveLength(1);
  row()[0].props.onClick();
  expect(start).toHaveBeenCalledOnce();
});
