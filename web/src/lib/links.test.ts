import { describe, expect, it } from 'vitest';
import { findLinks } from './links';

const PR = 'https://host.dev/pull/12';
const TESTS = 'https://host.dev/src/__tests__';
const LOCAL = 'http://localhost:3000';

/** A message, and where its addresses lead. Markdown.test.tsx runs the same table through
 * the links in the text. */
export const ADDRESSES: [text: string, ...urls: string[]][] = [
  // Behind a host or a port any letter or full-width mark ends it, and so does emphasis.
  ...['**@**', '**@**에서', '@에서 확인', '__@__', '~~@~~를', '@。', '@、次に', '（@）', '@で開く', '打开@查看', '@で確認', '**서버: @**', '**서버: @**입니다']
    .map((text): [string, string] => [text.replace('@', LOCAL), LOCAL]),
  [`**${LOCAL}/**에서`, LOCAL + '/'],
  [`https://react.dev에서 ${LOCAL}/guide를`, 'https://react.dev', LOCAL + '/guide'],
  ['https://test한국.kr/a', 'https://test한국.kr/a'],
  ['http://를 붙이세요. https:// 와 http://**에서'],

  // In a path a particle ends it: a Korean one with the word, a Japanese one anywhere.
  ...['를 보세요', '에서는', '까지.', 'です。', 'の', 'と、', '。次に', 'で、次に', 'を確認してください', 'で確認', 'には', 'は必要', 'が開く', 'へ進む', 'からです', 'まで',
    '查看', '打开', '进行测试', '的说明', '了', '是最新的', '请查看', '访问', '即可', '可以打开', '，请查看']
    .map((rest): [string, string] => [PR + rest, PR]),
  [`**${PR}를**`, PR],
  [`打开${PR}查看`, PR],
  ['https://host.dev/제12장.pdf를 보세요', 'https://host.dev/제12장.pdf'],
  ['https://host.dev/?tab=usage에서', 'https://host.dev/?tab=usage'],
  ['https://host.dev/wiki/Item_(A)에서', 'https://host.dev/wiki/Item_(A)'],
  // Other letters are a part of it.
  ...['wiki/한국어', 'wiki/한국어/문법', 'wiki/한국어_2판', 's?q=한국어&n=1', 's?q=react한글', 'wiki/서울_(도시)', '2024년/보고서', 'docs#2단계-설치', '東京（駅）', 'wiki/東京（A）',
    'wiki/C언어', 'w/2024년', 'wiki/Python入門', 'wiki/Cの歴史', 'wiki/C_(Unicodeで)']
    .flatMap(path => ['@', '참고: @ 를', '@。次に', '（@）を見る'].map((text): [string, string] => [text.replace('@', 'https://host.dev/' + path), 'https://host.dev/' + path])),

  // Marks at the end of a path go only when the same ones are open earlier on the line.
  ...['@', '@.', '@에서', '**@**', '**@**에서', '~~@~~를', '폴더 @ 참고', '**폴더: @**', '**폴더: @**입니다']
    .map((text): [string, string] => [text.replace('@', TESTS), TESTS]),
  ['https://host.dev/~ https://host.dev/a*', 'https://host.dev/~', 'https://host.dev/a*'],
  ...['*@*', '_@_를', '**_@_**.', '**PR: @**', '**PR: @**입니다', '**PR: @.**', '*PR: @*', '_PR: @_', '~~PR: @~~는', '**PR _새것_: @** 확인', '**PR `a`: @**입니다', '이것은**PR @**입니다',
    '2 ** 3, **PR: @**입니다', '**PR: @**(병합됨)', '***PR: @***입니다', '**PR *새것: @***입니다','**PR:** @', '**PR** @를']
    .map((text): [string, string] => [text.replace('@', PR), PR]),
  [`**A: https://host.dev/1** / **B: ${PR}**입니다`, 'https://host.dev/1', PR],
  [`**A: https://host.dev/1**, **B: ${PR}**`, 'https://host.dev/1', PR],
  [`**A: https://host.dev/1**입니다 **B: ${PR}**입니다`, 'https://host.dev/1', PR],
  // Neither closed emphasis nor marks in code, in another address or on another line open one.
  ...['**폴더** @', '`**` @', '`__init__` @', 'https://host.dev/__init__ @', 'https://host.dev/__a @', '__\n@', 'snake_case__ @']
    .map((text): [string, ...string[]] => [text.replace('@', TESTS), ...(/https\S+/.exec(text) ?? []), TESTS]),
  ['_참고: https://host.dev/wiki/한국_역사 보기_', 'https://host.dev/wiki/한국_역사'],

  // Written as a link or in angle brackets it is taken as it is.
  ...['https://host.dev/a를', TESTS, 'https://host.dev/12で', PR + 'を確認']
    .flatMap(url => [`[문서](${url})를`, `[문서](${url} "제목")`, `<${url}>에서`].map((text): [string, string] => [text, url])),
];

it.each(ADDRESSES)('finds the addresses of %j', (text, ...urls) => {
  expect(findLinks(text, 10).map(l => l.url)).toEqual(urls.map(url => new URL(url).toString()));
});

describe('findLinks', () => {
  it('finds dev servers and web pages, in order, once each', () => {
    const text =
      'Started on http://localhost:5173/ and see https://vite.dev/guide/. Also localhost:5173 again, ' +
      'and the API at 127.0.0.1:8080/api/health. (Docs: https://react.dev/learn).';
    const links = findLinks(text, 10);
    expect(links.map((l) => l.url)).toEqual([
      'http://localhost:5173/',
      'https://vite.dev/guide/',
      'http://127.0.0.1:8080/api/health',
      'https://react.dev/learn',
    ]);
    expect(links[0]).toMatchObject({ label: 'localhost:5173', local: true });
    expect(links[1]).toMatchObject({ label: 'vite.dev/guide', local: false });
  });

  it('opens 0.0.0.0 as localhost and skips placeholders and other schemes', () => {
    const links = findLinks('Listening on 0.0.0.0:3000. See https://example.com/x, file:///etc/hosts, ftp://a.b');
    expect(links.map((l) => l.url)).toEqual(['http://localhost:3000/']);
  });

  it('keeps at most max links', () => {
    const text = Array.from({ length: 9 }, (_, i) => `https://site${i}.dev`).join(' ');
    expect(findLinks(text, 4)).toHaveLength(4);
  });

  it('keeps IPv6 hosts and balanced parentheses in an address', () => {
    expect(findLinks('open http://[::1]:5173/ now')[0]).toMatchObject({ url: 'http://[::1]:5173/', local: true });
    expect(findLinks('see https://host.dev/wiki/Item_(A).')[0].url).toBe('https://host.dev/wiki/Item_(A)');
    expect(findLinks('(see https://host.dev/z), then [x](https://host.dev/y)').map(l => l.url)).toEqual(['https://host.dev/z', 'https://host.dev/y']);
  });

  // The text shows none of the first two as a link, and Markdown itself reads the last as `/__tests`.
  it('finds an address in code, one without a scheme, and one whose own marks are those around it', () => {
    expect(findLinks(`__${TESTS}__`).map(l => l.url)).toEqual([TESTS]);
    expect(findLinks('`http://localhost:3000`에서').map(l => l.url)).toEqual(['http://localhost:3000/']);
    expect(findLinks('**서버: localhost:5173/guide**를').map(l => l.url)).toEqual(['http://localhost:5173/guide']);
  });
});
