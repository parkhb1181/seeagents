import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { HostSwitcher } from './Phone';

vi.mock('./ui', async (original) => ({
  ...await original<typeof import('./ui')>(),
  // The real one needs a page around it.
  ConfirmDialog: ({ title, children, confirmLabel, onConfirm, onClose }: Record<'title' | 'confirmLabel', string> & Record<'onConfirm' | 'onClose', () => void> & { children: ReactNode }) =>
    <div role="dialog" aria-label={title}>{children}<button onClick={onConfirm}>{confirmLabel}</button><button onClick={onClose}>Cancel</button></div>,
}));

let view: ReactTestRenderer;
afterEach(async () => {
  await act(async () => view.unmount());
  vi.unstubAllGlobals();
});

it('forgets the computer shown, on this phone only and after a question', async () => {
  const host = (id: string, desktopName: string) => ({ desktop: 'd_' + id, device: 'p_' + id, key: 'key', via: 'https://relay.invalid', name: 'Phone', desktopName });
  const old = host('old', 'Office'), now = host('now', 'Office');
  const rows = new Map([['seeagents.phone.hosts', JSON.stringify({ active: old.desktop, hosts: [old, now] })]]);
  const reload = vi.fn(), fetch = vi.fn();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('fetch', fetch);
  vi.stubGlobal('history', { replaceState: vi.fn() });
  vi.stubGlobal('location', { reload });
  vi.stubGlobal('localStorage', { getItem: (k: string) => rows.get(k) ?? null, setItem: (k: string, v: string) => rows.set(k, v), removeItem: (k: string) => rows.delete(k) });
  let broken = true;
  const put = vi.fn();
  vi.stubGlobal('indexedDB', { open: () => {
    const tx = { error: null, oncomplete: () => {}, onabort: () => {}, objectStore: () => ({ put, delete: vi.fn() }) };
    const req = { result: { transaction: () => tx, close: vi.fn() }, onsuccess: () => {} };
    queueMicrotask(() => { req.onsuccess(); queueMicrotask(() => broken ? tx.onabort() : tx.oncomplete()); });
    return req;
  } });
  const stored = () => JSON.parse(rows.get('seeagents.phone.hosts')!);
  const button = (label: string) => view.root.findAll(n => n.type === 'button' && (n.props['aria-label'] === label || n.children.join('') === label)).at(-1)!;
  const press = (label: string) => act(async () => button(label).props.onClick());

  await act(async () => { view = create(<HostSwitcher />); });
  await press('Computer menu');
  await press('Remove computer from this phone');
  expect(view.root.findByProps({ role: 'dialog' }).props['aria-label']).toBe('Remove Office?');
  // Ending its notices can fail: said before, not after.
  expect(view.root.findAllByType('p').map(p => p.children.join('')).join()).toContain('notifications may go on until you remove this phone on the computer');
  await press('Cancel');
  expect(view.root.findAllByProps({ role: 'dialog' })).toHaveLength(0);
  expect(stored().hosts).toHaveLength(2);

  // Not forgotten halfway: the question stays, with what went wrong.
  await press('Computer menu');
  await press('Remove computer from this phone');
  await press('Remove');
  expect(stored().hosts).toHaveLength(2);
  expect(reload).not.toHaveBeenCalled();
  expect(view.root.findAllByProps({ role: 'alert' }).length).toBeGreaterThan(0);

  broken = false;
  await press('Remove');
  expect(stored()).toEqual({ active: now.desktop, hosts: [now] });
  expect(put).toHaveBeenLastCalledWith([now], 'phone_hosts');
  expect(reload).toHaveBeenCalledOnce();
  // The computer itself is not asked for anything.
  expect(fetch).not.toHaveBeenCalled();
});
