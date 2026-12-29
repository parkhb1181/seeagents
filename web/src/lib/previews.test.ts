import { expect, it } from 'vitest';
import { previewTarget, typedPort } from './previews';

it('offers a phone only what it can open: plain http servers of this computer', () => {
  expect(previewTarget('http://localhost:4801/a?b#c')).toEqual({ port: 4801, path: '/a?b#c' });
  expect(previewTarget('https://localhost:4801/')).toBeNull();
  expect(previewTarget('http://example.com/')).toBeNull();
  expect(typedPort('localhost:4801')).toBe(4801);
});
