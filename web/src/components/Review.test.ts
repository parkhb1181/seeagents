import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { SplitLine } from './Review';
import { commentsPrompt, draftReply } from './GitBar';
import { parseDiff, splitRows, splitDraft } from '../lib/diff';
import { highlightLine, langOf } from '../lib/highlight';
import type { ChatEvent, PrComment } from '../types';

const diff = 'diff --git a/src/a.ts b/src/a.ts\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,3 @@\n-const x = 1;\n+const x = 2;\n+const y = 3;\n keep\n\\ No newline at end of file\n';

describe('review diff presentation', () => {
  it('keeps the exact hunk including the no-newline marker and aligns replacement lines', () => {
    const [file] = parseDiff(diff);
    expect(file.hunks[0].raw).toBe(diff.slice(diff.indexOf('@@')));
    const rows = splitRows(file.hunks[0].lines);
    expect(rows.map(({ left, right }) => [left?.old ?? null, right?.new ?? null])).toEqual([[1, 1], [null, 2], [2, 3]]);
    const html = renderToStaticMarkup(createElement('table', {}, createElement('tbody', {}, rows.map((row, i) =>
      createElement(SplitLine, { ...row, key: i, render: (line) => line.text, onStart: () => {} }),
    ))));
    expect(html).toContain('diff-side-del');
    expect(html).toContain('diff-side-add');
    expect(html).toContain('diff-side-empty');
    expect(html).toContain('const x = 1;');
    expect(html).toContain('const x = 2;');
    expect(html).toContain('Add a note');
  });

  it('highlights common code without changing text or requiring a grammar bundle', () => {
    const text = 'const s = "a"; // 42';
    const tokens = highlightLine(text, langOf('a.ts'));
    expect(tokens.map((x) => x.text).join('')).toBe(text);
    expect(tokens.map((x) => x.kind)).toContain('kw');
    expect(tokens.map((x) => x.kind)).toContain('str');
    expect(tokens.at(-1)?.kind).toBe('com');
    expect(highlightLine(text, langOf('README.md'))).toEqual([{ text, kind: null }]);
  });
});

const event = (kind: string, text: string): ChatEvent => ({ kind, text, offset: 0, index: 0, timestamp: '', file: '', failed: false });
describe('git finish draft and PR feedback', () => {
  it('does not accept an older message or a different turn', () => {
    const tag = 'seeagents-draft-test';
    const answer = '\x60\x60\x60' + tag + '\nTitle\nBody\n\x60\x60\x60';
    const prior = event('assistant', answer);
    const req = event('user', 'draft ' + tag);
    expect(draftReply([prior, req], tag)).toBeNull();
    expect(draftReply([req, event('user', 'other'), prior], tag)).toBeNull();
    expect(splitDraft(draftReply([prior, req, event('assistant', answer)], tag)!)).toEqual({ title: 'Title', body: 'Body' });
  });

  it('includes PR comment author, location, verdict and text in the unsent prompt', () => {
    const c: PrComment = { kind: 'inline', author: 'reviewer', path: 'src/a.ts', line: 2, at: '', url: '', body: 'Please add a test.', state: 'CHANGES_REQUESTED' };
    expect(commentsPrompt([c], 'Review:')).toBe('Review:\n\n- @reviewer — src/a.ts:2 (CHANGES_REQUESTED)\nPlease add a test.');
  });
});
