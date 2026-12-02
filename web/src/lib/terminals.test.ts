import { expect, it, vi } from 'vitest';
import { discardLayoutTerminals } from './terminals';

it('discards the remaining desktop shells when one is already gone', () => {
  const close = vi.fn().mockRejectedValueOnce(new Error('gone')).mockResolvedValue({ closed: true });
  discardLayoutTerminals([
    { provider: 'terminal', id: 'term-1', cwd: '/work' },
    { provider: 'terminal', id: 'term-2', cwd: '/work' },
  ], false, close);
  expect(close.mock.calls).toEqual([['term-1'], ['term-2']]);
});
