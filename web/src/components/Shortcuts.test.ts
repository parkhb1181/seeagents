import { expect, it } from 'vitest';
import { isNextNeedsKey } from './Shortcuts';

it('opens the next waiting session with Shift and J or U, whatever the case', () => {
  for (const key of ['j', 'J', 'u', 'U']) expect(isNextNeedsKey({ key, shiftKey: true })).toBe(true);
  expect(isNextNeedsKey({ key: 'j', shiftKey: false })).toBe(false);
  expect(isNextNeedsKey({ key: 'k', shiftKey: true })).toBe(false);
});
