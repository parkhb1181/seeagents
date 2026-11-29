import { createContext, useContext } from 'react';
import en from './en.json';
import ko from './ko.json';
import ja from './ja.json';
import zhCN from './zh-CN.json';
import type { Lang } from '../lib/format';
import type { LangSetting } from '../types';

export type { Lang };

type Leaves<T, P extends string = ''> = {
  [K in keyof T & string]: T[K] extends string ? `${P}${K}` : Leaves<T[K], `${P}${K}.`>;
}[keyof T & string];

/** Every translation key, derived from en.json (the reference dictionary). */
export type TKey = Leaves<typeof en>;
export type TParams = Record<string, string | number>;

export const LANGS: Lang[] = ['ko', 'en', 'ja', 'zh-CN'];

/** Names of the languages in their own language — intentionally not translated. */
export const LANG_NAMES: Record<Lang, string> = {
  ko: '한국어',
  en: 'English',
  ja: '日本語',
  'zh-CN': '简体中文',
};

export function flatten(obj: unknown, prefix = '', out: Record<string, string> = {}): Record<string, string> {
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    if (typeof v === 'string') out[prefix + k] = v;
    else if (v && typeof v === 'object') flatten(v, `${prefix}${k}.`, out);
  }
  return out;
}

export const DICTIONARIES: Record<Lang, Record<string, string>> = {
  en: flatten(en),
  ko: flatten(ko),
  ja: flatten(ja),
  'zh-CN': flatten(zhCN),
};

/**
 * Look up `key` in `lang` (falling back to English, then the key itself) and fill `{name}` params.
 * When `params.n === 1` and a `<key>_one` entry exists, that singular form is used.
 */
export function translate(lang: Lang, key: TKey, params?: TParams): string {
  const dict = DICTIONARIES[lang] ?? DICTIONARIES.en;
  let text: string | undefined;
  if (params && params.n === 1) text = dict[`${key}_one`] ?? DICTIONARIES.en[`${key}_one`];
  text ??= dict[key] ?? DICTIONARIES.en[key] ?? key;
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (whole, name: string) =>
    params[name] === undefined ? whole : String(params[name]),
  );
}

/** Map an OS/browser locale to a supported language; anything else is English. */
export function matchLang(locale: string | null | undefined): Lang {
  const l = (locale ?? '').toLowerCase();
  if (l.startsWith('ko')) return 'ko';
  if (l.startsWith('ja')) return 'ja';
  if (l.startsWith('zh')) return 'zh-CN';
  return 'en';
}

export function resolveLang(setting: LangSetting | undefined, osLocale?: string | null): Lang {
  if (setting && setting !== 'system' && LANGS.includes(setting)) return setting;
  return matchLang(osLocale || (typeof navigator === 'undefined' ? 'en' : navigator.language));
}

export type TFn = (key: TKey, params?: TParams) => string;

export interface I18n {
  lang: Lang;
  t: TFn;
}

export const I18nContext = createContext<I18n>({
  lang: 'en',
  t: (key, params) => translate('en', key, params),
});

export const useT = (): I18n => useContext(I18nContext);
