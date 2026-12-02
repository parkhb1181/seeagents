import { useState, type ReactNode } from 'react';
import { useSettings } from '../state/app';
import { useT } from '../i18n';

function RevealButton() {
  const { t } = useT();
  const [shown, setShown] = useState(false);
  return <button type="button" className="link-btn mask-reveal" data-revealed={shown}
    onClick={() => setShown(v => !v)}>{t(shown ? 'a11y.hideContent' : 'a11y.showContent')}</button>;
}

/** Keep the control outside the blurred content, including when a reply is streaming. */
export function MaskedContent({ children }: { children: ReactNode }) {
  const { settings } = useSettings();
  return <>{settings.privacy.mask && <RevealButton />}{children}</>;
}
