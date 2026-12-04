import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { DICTIONARIES, LANGS, matchLang, resolveLang, translate, type TKey } from './index';

const en = DICTIONARIES.en;
const enKeys = Object.keys(en).sort();
const placeholders = (s: string) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === 'mock' ? [] : sourceFiles(path);
    return /\.tsx?$/.test(name) && !name.endsWith('.test.ts') ? [path] : [];
  });
}

describe('i18n dictionaries', () => {
  it('ships exactly the four supported languages', () => {
    expect([...LANGS].sort()).toEqual(['en', 'ja', 'ko', 'zh-CN']);
    expect(Object.keys(DICTIONARIES).sort()).toEqual(['en', 'ja', 'ko', 'zh-CN']);
  });

  it.each(LANGS)('%s has every key of en and no extras', (lang) => {
    expect(Object.keys(DICTIONARIES[lang]).sort()).toEqual(enKeys);
  });

  it.each(LANGS)('%s has no empty strings', (lang) => {
    const empty = Object.entries(DICTIONARIES[lang]).filter(([, v]) => v.trim() === '');
    expect(empty).toEqual([]);
  });

  it.each(LANGS)('%s uses the same {placeholders} as en', (lang) => {
    const mismatched = enKeys.filter((k) => {
      // A singular form may legitimately drop {n}.
      const want = placeholders(en[k]).filter((p) => !(k.endsWith('_one') && p === 'n'));
      const got = placeholders(DICTIONARIES[lang][k] ?? '').filter((p) => !(k.endsWith('_one') && p === 'n'));
      return JSON.stringify(want) !== JSON.stringify(got);
    });
    expect(mismatched).toEqual([]);
  });

  it.each(['ko', 'ja', 'zh-CN'] as const)('%s is actually translated', (lang) => {
    const same = enKeys.filter((k) => DICTIONARIES[lang][k] === en[k] && /[a-z]{4,}/i.test(en[k]));
    // Brand-like values (e.g. "5h") may match; whole sentences must not.
    expect(same).toEqual([]);
  });

  it.each(LANGS)('%s removes Settings credits without removing quota credits', (lang) => {
    expect(DICTIONARIES[lang]['set.credits']).toBeUndefined();
    expect(DICTIONARIES[lang]['set.creditsDesc']).toBeUndefined();
    expect(DICTIONARIES[lang]['quota.credits']).toBeTruthy();
  });

  it('every singular key has a plural base', () => {
    const orphans = enKeys.filter((k) => k.endsWith('_one') && !(k.slice(0, -4) in en));
    expect(orphans).toEqual([]);
  });

  it('every literal key used in the source exists', () => {
    const src = join(__dirname, '..');
    const used = new Set<string>();
    for (const file of sourceFiles(src)) {
      const text = readFileSync(file, 'utf8');
      for (const m of text.matchAll(/\bt\(\s*'([a-zA-Z]+\.[a-zA-Z0-9_]+)'/g)) used.add(m[1]);
      for (const m of text.matchAll(/'((?:set|acct|sidebar|composer)\.[a-zA-Z0-9_]+)'/g)) used.add(m[1]);
    }
    expect(used.size).toBeGreaterThan(150);
    expect([...used].filter((k) => !(k in en))).toEqual([]);
  });
});

describe('translate', () => {
  it('fills parameters', () => {
    expect(translate('en', 'pane.label', { n: 3 })).toBe('Pane 3');
    expect(translate('ko', 'pane.label', { n: 3 })).toBe('칸 3');
  });

  it('uses the singular form when n is 1', () => {
    expect(translate('en', 'tx.ranCommands', { n: 1 })).toBe('Ran 1 command');
    expect(translate('en', 'tx.ranCommands', { n: 4 })).toBe('Ran 4 commands');
    expect(translate('ja', 'tx.filesChanged', { n: 1 })).toContain('1');
  });

  it('leaves unknown placeholders intact and falls back to the key', () => {
    expect(translate('en', 'pane.label')).toBe('Pane {n}');
    expect(translate('en', 'nope.missing' as TKey)).toBe('nope.missing');
  });
});

describe('language resolution', () => {
  it('maps OS locales to supported languages, defaulting to English', () => {
    expect(matchLang('ko-KR')).toBe('ko');
    expect(matchLang('ja')).toBe('ja');
    expect(matchLang('zh-TW')).toBe('zh-CN');
    expect(matchLang('fr-FR')).toBe('en');
    expect(matchLang(undefined)).toBe('en');
  });

  it('prefers an explicit setting over the OS locale', () => {
    expect(resolveLang('ja', 'ko-KR')).toBe('ja');
    expect(resolveLang('system', 'ko-KR')).toBe('ko');
    expect(resolveLang(undefined, 'de')).toBe('en');
  });
});
