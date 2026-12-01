import { describe, expect, it } from 'vitest';
import { displayTitle, sameTitle } from './title';

describe('displayTitle', () => {
  it('drops leading [tags]', () => {
    expect(displayTitle('[SeeAgents] fix the sidebar')).toBe('fix the sidebar');
    expect(displayTitle('[조사 대상] Orca 하나만 깊게: 구조')).toBe('Orca 하나만 깊게: 구조');
    expect(displayTitle('[a][b] - two tags')).toBe('two tags');
  });
  it('cuts absolute paths to their last folder', () => {
    expect(displayTitle('먼저 /Users/demo/project/seeagents/web 에서 점검')).toBe('먼저 web 에서 점검');
    expect(displayTitle('open ~/code/app/ now')).toBe('open app now');
    expect(displayTitle('see C:\\work\\repo\\src please')).toBe('see src please');
  });
  it('keeps plain titles and never returns an empty string', () => {
    expect(displayTitle('Add a --json flag')).toBe('Add a --json flag');
    expect(displayTitle('a/b test')).toBe('a/b test');
    expect(displayTitle('[only a tag]')).toBe('[only a tag]');
  });
});

describe('sameTitle', () => {
  it('matches repeats of the parent title', () => {
    expect(sameTitle('Review the sidebar code', 'review the sidebar code.')).toBe(true);
    expect(sameTitle('[SeeAgents] Review the sidebar code for bugs', 'Review the sidebar code for…')).toBe(true);
    expect(sameTitle('Map the quota collector', 'Draft the wireframes')).toBe(false);
    expect(sameTitle('', '')).toBe(false);
  });
});
