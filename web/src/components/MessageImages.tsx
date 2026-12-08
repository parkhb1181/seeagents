import { useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import { FileText } from 'lucide-react';
import { attachedFilename, messageAttachments } from '../lib/attach';
import { RichText } from './ui';

export function Thumbnail({ name, index }: { name: string; index: number }) {
  const { t } = useT();
  const element = useRef<HTMLSpanElement>(null);
  const [src, setSrc] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    const load = () => api.attachmentPreview(name, controller.signal).then(
      r => { if (!controller.signal.aborted) setSrc(r.data); },
      () => { if (!controller.signal.aborted) setFailed(true); },
    );
    const observer = typeof IntersectionObserver === 'undefined' ? null :
      new IntersectionObserver(entries => {
        if (entries.some(e => e.isIntersecting)) { observer?.disconnect(); void load(); }
      }, { rootMargin: '200px' });
    if (observer && element.current) observer.observe(element.current);
    else void load();
    return () => { observer?.disconnect(); controller.abort(); };
  }, [name]);
  const label = t('composer.imageAlt') + ' ' + (index + 1);
  return <span ref={element} className="tx-thumbnail" aria-busy={!src && !failed}>
    {failed ? <small>{label} · {t('tx.imageUnavailable')}</small> :
      src ? <img src={src} alt={label} onError={() => setFailed(true)} /> : <small>{label}</small>}
  </span>;
}

/** A pending bubble may show only the typed text while its submitted payload carries the images. */
export function UserMessageContent({ text, recordText }: { text: string; recordText?: string }) {
  const parsed = messageAttachments(text);
  const names = recordText && recordText !== text ? messageAttachments(recordText).names : parsed.names;
  return <>{parsed.text && <RichText text={parsed.text} />}
    {names.length > 0 && <span className="tx-thumbnails">{names.map((name, i) =>
      attachedFilename(name) ? <span key={name + i} className="tx-file"><FileText size={14} />{attachedFilename(name)}</span> : <Thumbnail key={name + i} name={name} index={i} />)}</span>}
  </>;
}
