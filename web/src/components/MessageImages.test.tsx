import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { messageImagePaths } from '../lib/attach';
import { AgentImages, ImageSessionContext } from './MessageImages';

let view: ReactTestRenderer | undefined;
afterEach(async () => {
  await act(async () => view?.unmount());
  view = undefined;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('finds distinct local raster paths in order and stops at four', () => {
  expect(messageImagePaths('saved to out/chart.png. `out/chart.png` "/tmp/my chart.JPEG" ![plot](./plot.gif) C:\\out\\한글.webp extra.jpg'))
    .toEqual(['out/chart.png', '/tmp/my chart.JPEG', './plot.gif', 'C:\\out\\한글.webp']);
  expect(messageImagePaths('https://site/a.png //host/b.jpg file:///c.gif data:image/png;base64,abc x.svg y.png.js z.jpg?x `a.jpg`'))
    .toEqual(['a.jpg']);
});

it('counts Markdown destinations without previewing labels or parts of remote URLs', () => {
  expect(messageImagePaths('![a.png](out/a.png) [b.jpg](out/b.jpg) ![c.gif](out/c.gif) last.png'))
    .toEqual(['out/a.png', 'out/b.jpg', 'out/c.gif', 'last.png']);
  expect(messageImagePaths('![chart.png](https://example.org/chart.png) [see plot.jpg](//host/(plot.jpg)) local.png'))
    .toEqual(['local.png']);
  expect(messageImagePaths('[**see [x.png]**](<out/a b.jpg> "title.png") ![y.gif][ref] z.png\n\n[ref]: out/plot.gif'))
    .toEqual(['out/a b.jpg', 'out/plot.gif', 'z.png']);
  expect(messageImagePaths('https://host/(remote.png) local.jpg')).toEqual(['local.jpg']);
});

it('loads on intersection and leaves no layout for fetch or image failures', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const visible: (() => void)[] = [];
  vi.stubGlobal('IntersectionObserver', class {
    constructor(notify: (entries: { isIntersecting: boolean }[]) => void) {
      visible.push(() => notify([{ isIntersecting: true }]));
    }
    observe() {}
    disconnect() {}
  });
  const load = vi.spyOn(api, 'sessionImage').mockRejectedValueOnce(new Error('404')).mockResolvedValue({ data: 'data:image/jpeg;base64,AQ==' });
  await act(async () => {
    view = create(<ImageSessionContext.Provider value={{ session: { provider: 'codex', id: 'fixture' } }}>
      <AgentImages text="gone.png chart.jpg" />
    </ImageSessionContext.Provider>, { createNodeMock: () => ({}) });
  });
  expect(load).not.toHaveBeenCalled();
  await act(async () => visible.forEach(show => show()));
  expect(load).toHaveBeenCalledWith('codex', 'fixture', 'chart.jpg', expect.any(AbortSignal));
  const image = view!.root.findByType('img');
  expect(image.props.alt).toBe('Preview of chart.jpg');
  await act(async () => image.props.onError());
  expect(view!.toJSON()).toBeNull();
});
