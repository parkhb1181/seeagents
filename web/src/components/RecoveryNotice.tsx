import { useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import { usePoll } from '../lib/poll';

const SEEN = 'seeagents.recoveryRenewedSeen';
const seenAt = () => { try { return Number(localStorage.getItem(SEEN)) || 0; } catch { return 0; } };

/** Says once that the damaged chat recovery file was replaced, and what that means. */
export function RecoveryNotice() {
  const { t } = useT();
  const [seen, setSeen] = useState(seenAt);
  const { data } = usePoll(signal => api.getMeta(signal), 60_000, { pauseWhenHidden: true });
  const at = data?.recoveryRenewed;
  if (!at || at <= seen) return null;
  const close = () => {
    setSeen(at);
    try { localStorage.setItem(SEEN, String(at)); } catch { /* Shown again next time. */ }
  };
  return (
    <p className="banner" role="status">
      {t('recovery.renewed')}{' '}
      <button type="button" className="link-btn small" onClick={close}>{t('common.close')}</button>
    </p>
  );
}
