import { useT } from '../i18n';
import type { WindowNames } from '../lib/quota';

/** The words windowLabel() needs, in the UI language. */
export function useWindowNames(): WindowNames {
  const { t } = useT();
  return { five: t('acct.five'), week: t('acct.week'), credits: t('quota.extraUsage') };
}
