import { expect, it, vi } from 'vitest';
import { discardLayoutTerminals } from './terminals';

it('keeps a shell another window may still be using when layout restore is off', () => {
  const close = vi.fn();
  discardLayoutTerminals([{ provider: 'terminal', id: 'term-1', cwd: '/work' }], false, close);
  expect(close).not.toHaveBeenCalled();
});
