import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import { messageImagePaths } from '../lib/attach';
import * as phone from '../lib/phone';
import { Markdown } from './Markdown';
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

const words = () => {
  const text = (n: unknown): string => typeof n === 'string' ? n : Array.isArray(n) ? n.map(text).join('') : text((n as { children?: unknown } | null)?.children ?? '');
  return text(view!.toJSON()).trim();
};
const show = async (text: string, session: { provider: 'codex'; id: string } | null = { provider: 'codex', id: 'fixture' }, streaming?: string) => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  await act(async () => { view = create(<ImageSessionContext.Provider value={{ session, streaming }}><Markdown text={text} blockKey="1:0" /></ImageSessionContext.Provider>); });
};

it('tells an image in words on a phone, without loading it', async () => {
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  const load = vi.spyOn(api, 'sessionImage');
  await show('Done: ![매출 그래프](out/chart.png)');
  expect(words()).toBe('Done: 매출 그래프');
  await act(async () => view!.unmount());
  await show('Done: ![](out/%ED%95%9C%20a.png) ![][r] ![ ](https://host/b/remote.png?x=/y) ![](data:image/png;base64,AAAA)\n\n[r]: <C:\\out\\ref.png>');
  expect(words()).toBe('Done: 한 a.png ref.png remote.png');
  expect(load).not.toHaveBeenCalled();
  expect(view!.root.findAllByType('img')).toHaveLength(0);
});

it('tells an image in words on the desktop only when it is not shown', async () => {
  const load = vi.spyOn(api, 'sessionImage').mockImplementation(async (_p, _id, name) => {
    if (name.includes('gone')) throw new Error('404');
    return { data: 'data:image/jpeg;base64,AQ==' };
  });
  await show('![shown](<out/한글 a.png>) ![missing](out/gone.png) ![vector](a.svg)');
  expect(words().replace(/\s+/g, ' ')).toBe('missing vector');
  expect(load).toHaveBeenCalledTimes(2);
  await act(async () => view!.root.findByType('img').props.onError());
  expect(words()).toBe('shown missing vector');
  await act(async () => view!.unmount());
  // Not known yet while the reply is written.
  await show('![shown](a.png)', undefined, '1:0');
  expect(words()).toBe('');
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
