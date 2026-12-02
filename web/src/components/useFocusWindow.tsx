import { api } from '../api';
import { useT } from '../i18n';
import type { BoardSession } from '../types';

export type Notice = { tone: 'ok' | 'error'; text: string } | null;

export function useFocusWindow(session: BoardSession | undefined, setNotice: (n: Notice) => void) {
  const { t } = useT();
  return () => {
    if (!session) return;
    api.focusWindow(session.provider, session.id).then(
      (r) => setNotice(r.ok ? { tone: 'ok', text: t('composer.focusOk') } : { tone: 'error', text: t('composer.focusFail') }),
      () => setNotice({ tone: 'error', text: t('composer.focusFail') }),
    );
  };
}
