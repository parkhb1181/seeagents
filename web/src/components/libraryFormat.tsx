import { useMemo } from 'react';
import { useT } from '../i18n';

export const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function useDateFmt() {
  const { lang } = useT();
  return useMemo(
    () => new Intl.DateTimeFormat(lang, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }),
    [lang],
  );
}
