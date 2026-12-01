import { expect, it } from 'vitest';
import { compactThreshold } from './ContextRing';

it('matches the configured threshold, the 60% window cap and the 100k floor', () => {
  expect(compactThreshold(200_000, 200_000)).toBe(120_000);
  expect(compactThreshold(160_000, 1_000_000)).toBe(160_000);
  expect(compactThreshold(200_000, 100_000)).toBe(100_000);
  expect(compactThreshold(200_000, 0)).toBe(200_000);
});
