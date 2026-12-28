import { expect, it, vi } from 'vitest';
import { api } from '../api';
import { attachFiles } from './attachFiles';
import { readDraft, receiveUploads, type DraftImage } from './composerDraft';
import { clearNewSessionDraft, draftHasWork } from './draftPane';

it('keeps an upload whose box went off the screen, unless the draft was thrown away', async () => {
  const waiting: ((path: string) => void)[] = [];
  vi.spyOn(api, 'attachFile').mockImplementation(() => new Promise(done => { waiting.push(path => done({ path } as never)); }));
  const drop = (draft: string) => {
    let list: DraftImage[] = [];
    attachFiles([new File(['x'], 'a.txt')], { draft, shown: () => false, onPhone: false, current: () => list, update: change => { list = change(list); }, fail: () => {}, t: (k => k) as never });
    return (next: DraftImage[]) => { list = next; };
  };
  drop('draft:a');
  drop('draft:b');
  drop('draft:c');
  drop('draft:d')([]);
  expect(draftHasWork('draft:a')).toBe(true);
  clearNewSessionDraft('draft:b');
  const add = vi.fn();
  const stop = receiveUploads('draft:c', add);
  waiting.forEach((done, i) => done(`/up/${i}`));
  await new Promise(done => setTimeout(done));
  expect(readDraft('draft:a')?.images.map(i => i.path)).toEqual(['/up/0']);
  expect(readDraft('draft:b')).toBeUndefined();
  expect(add.mock.calls[0][0].path).toBe('/up/2');
  // Taken out of the box before that went away.
  expect(readDraft('draft:d')).toBeUndefined();
  expect(draftHasWork('draft:b')).toBe(false);
  stop();
  vi.restoreAllMocks();
});
