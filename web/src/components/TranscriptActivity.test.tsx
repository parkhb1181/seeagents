import { act, create, type ReactTestInstance, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { ChatEvent } from '../types';
import type { RecapTarget } from '../lib/returnSummary';
import { Transcript, type SessionEventsState } from './Transcript';

const base: SessionEventsState = {
  events: [], hasOlder: false, older: 'idle', loading: false, error: null,
  partial: false, activeRun: false, synced: true, loadEarlier: vi.fn(), refresh: vi.fn(),
};
const event = (offset: number, kind: string, text: string, more: Partial<ChatEvent> = {}): ChatEvent =>
  ({ offset, index: 0, kind, text, file: '', failed: false, timestamp: '', ...more });
const command = (offset: number, name: string) => [
  event(offset, 'command', name, { tool_use_id: name }),
  event(offset + 1, 'result', `output of ${name}`, { tool_use_id: name }),
];
const diff = (offset: number) => event(offset, 'diff', '+a', { file: 'a.rs' });
const search = (offset: number) => event(offset, 'tool', 'query', { tool_use_id: `web${offset}`, web: { kind: 'search', status: 'done' } });

let view: ReactTestRenderer;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('CSS', { escape: (s: string) => s });
});
afterEach(async () => { await act(async () => view.unmount()); vi.unstubAllGlobals(); });

const show = (events: ChatEvent[], live = true, reveal: RecapTarget | null = null) => act(async () => {
  const node = <Transcript state={{ ...base, events }} live={live} changesOnly={false} reveal={reveal} />;
  if (view && view.toJSON()) view.update(node); else view = create(node);
});
const text = (node: ReactTestInstance): string => node.children.map(c => typeof c === 'string' ? c : text(c)).join('');
const toggles = () => view.root.findAll(n => n.type === 'button' && n.props['aria-expanded'] !== undefined);
const toggle = (label: string) => toggles().find(n => text(n).includes(label))!;
const click = (label: string) => act(async () => { toggle(label).props.onClick(); });
const page = () => text(view.root);

it('keeps an opened command and its output open when other activities join it', async () => {
  const first = command(10, 'pwd');
  await show([event(1, 'user', 'go'), ...first]);
  await click('command');
  await click('pwd');
  expect(page()).toContain('output of pwd');
  const row = toggle('pwd');
  // Grouped for the first time: the same row, so its scroll position and focus stay too.
  const grouped = [event(1, 'user', 'go'), ...first, diff(20)];
  await show(grouped);
  expect(toggle('Activity').props['aria-expanded']).toBe(true);
  expect(page()).toContain('output of pwd');
  expect(toggle('pwd')).toBe(row);
  // More join, and the turn ends.
  await show([...grouped, search(30)]);
  await show([...grouped, search(30), event(40, 'assistant', 'done')], false);
  expect(page()).toContain('output of pwd');
  expect(toggle('web search').props['aria-expanded']).toBe(false);
});

it('keeps it open when earlier activities are loaded in front of it', async () => {
  const late = [...command(110, 'pwd'), diff(120)];
  await show(late);
  await click('Activity');
  await click('command');
  await click('pwd');
  await show([...command(90, 'ls'), search(100), ...late]);
  expect(toggle('Activity').props['aria-expanded']).toBe(true);
  expect(page()).toContain('output of pwd');
  // The commands themselves can be joined by earlier ones as well.
  await show([...command(80, 'id'), ...command(90, 'ls'), search(100), ...late]);
  expect(page()).toContain('output of pwd');
  expect(page()).not.toContain('output of ls');
});

it('leaves closed what was closed, also inside a group', async () => {
  const first = command(10, 'pwd');
  await show(first);
  await show([...first, diff(20)]);
  expect(toggle('Activity').props['aria-expanded']).toBe(false);
  await click('Activity');
  await click('command');
  await click('pwd');
  await click('Activity');
  await show([...command(5, 'ls'), search(8), ...first, diff(20), search(30)]);
  expect(toggle('Activity').props['aria-expanded']).toBe(false);
  await click('Activity');
  expect(page()).not.toContain('output of pwd');
});

it('leaves an opened command closed once the reader closed it before the grouping', async () => {
  const first = command(10, 'pwd');
  await show(first);
  await click('command');
  await click('command');
  await show([...first, diff(20)]);
  expect(toggle('Activity').props['aria-expanded']).toBe(false);
});

it('keeps a command open that a jump opened, unless the reader closed it', async () => {
  const first = command(10, 'pwd');
  const target = { block: '10:0', item: '10:0' } as RecapTarget;
  await show(first, true, target);
  expect(page()).toContain('output of pwd');
  await show([...first, diff(20)], true, target);
  expect(page()).toContain('output of pwd');
  await click('Activity');
  await show([...command(5, 'ls'), search(8), ...first, diff(20)], true, target);
  expect(toggle('Activity').props['aria-expanded']).toBe(false);
});
