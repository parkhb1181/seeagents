import { expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { PlainTail } from './LiveTail';

it('shows the heading being typed as a heading, not raw hashes', () => {
  expect(renderToStaticMarkup(<PlainTail text="## 소제" />)).toBe('<div class="md md-plain"><h2>소제</h2></div>');
  expect(renderToStaticMarkup(<PlainTail text={'앞 문장\n### 제목 ##'} />)).toBe('<div class="md md-plain"><p>앞 문장</p><h3>제목</h3></div>');
  expect(renderToStaticMarkup(<PlainTail text="#태그 그대로" />)).toBe('<div class="md md-plain"><p>#태그 그대로</p></div>');
});
