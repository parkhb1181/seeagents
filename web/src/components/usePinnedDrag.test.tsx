import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { MouseEvent as ReactMouseEvent } from 'react';
import type { BoardSession } from '../types';
import { usePinnedDrag } from './usePinnedDrag';

const session = { id: 'a', provider: 'claude', status: 'done', updated_at: '' } as BoardSession;
const update = vi.fn();
let drag: ReturnType<typeof usePinnedDrag>;
let view: ReactTestRenderer;
const sessions = [session], pinned: BoardSession[] = [], meta = {};
function Probe() {
  drag = usePinnedDrag(pinned, sessions, meta, update);
  return null;
}
const send = (type: string, more: object = {}) =>
  act(async () => { window.dispatchEvent(Object.assign(new Event(type), more)); });
const move = (buttons = 1) => send('mousemove', { clientX: 40, clientY: 40, buttons });

beforeEach(async () => {
  update.mockReset();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('document', {
    elementFromPoint: () => ({ closest: (selector: string) => selector === '[data-drop]' ? { dataset: { drop: 'pin' } } : null }),
  });
  await act(async () => { view = create(<Probe />); });
  await act(async () => drag.start(session, { button: 0, clientX: 0, clientY: 0 } as ReactMouseEvent));
});
afterEach(async () => {
  await act(async () => view.unmount());
  vi.unstubAllGlobals();
});

it('pins a session dropped on the pinned list', async () => {
  await move();
  expect(drag.dragKey).toBe('claude:a');
  await send('mouseup');
  expect(update).toHaveBeenCalledExactlyOnceWith('claude:a', { pinned: true, archived: false, pinGroup: '', pinOrder: 0 });
  expect(drag.dragKey).toBeNull();
});

it.each([
  ['Escape', () => send('keydown', { key: 'Escape' })],
  ['losing focus', () => send('blur')],
  ['a move without a pressed button', () => move(0)],
])('%s cancels a drag with nothing saved', async (_name, cancel) => {
  await move();
  expect(drag.drop).not.toBeNull();
  await cancel();
  expect(drag.dragKey).toBeNull();
  expect(drag.drop).toBeNull();
  // The button may still be down.
  await move();
  await send('mouseup');
  expect(update).not.toHaveBeenCalled();
});

it('other keys leave a drag alone', async () => {
  await move();
  await send('keydown', { key: 'Shift' });
  expect(drag.dragKey).toBe('claude:a');
});
