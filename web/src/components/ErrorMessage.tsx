import { useT, type TKey } from '../i18n';
import { describeError } from '../lib/apiError';

/**
 * A caught error in words for the UI: a localized sentence for HTTP statuses, error codes and
 * network failures, with the raw status and message in the tooltip. `wrap` puts the text into
 * a sentence such as "Error: {msg}".
 */
export function ErrorMessage({ error, wrap }: { error: unknown; wrap?: TKey }) {
  const { t } = useT();
  const { text, detail } = describeError(t, error);
  return <span title={detail ? t('apiError.detail', { detail }) : undefined}>{wrap ? t(wrap, { msg: text }) : text}</span>;
}
