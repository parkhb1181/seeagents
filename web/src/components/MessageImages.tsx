import { createContext, useContext, useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import type { DraftImage } from '../lib/composerDraft';
import { FileText, X } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { sessionKey } from '../lib/status';
import type { PaneRef } from '../types';
import { attachedFilename, messageAttachments, messageImagePaths } from '../lib/attach';
import { RichText } from './ui';

export const ImageSessionContext = createContext<{ session: PaneRef | null; streaming?: string }>({ session: null });

export function AgentImages({ text, blockKey }: { text: string; blockKey?: string }) {
  const { session, streaming } = useContext(ImageSessionContext);
  if (!session || phoneMode() || (blockKey && streaming === blockKey)) return null;
  return messageImagePaths(text).map((name, index) =>
    <Thumbnail key={sessionKey(session) + ':' + name} name={name} index={index} session={session} />);
}

export function Thumbnail({ name, index, session }: { name: string; index: number; session?: PaneRef }) {
  const { t } = useT();
  const element = useRef<HTMLSpanElement>(null);
  const [src, setSrc] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    const load = () => {
      const request = session ? api.sessionImage(session.provider, session.id, name, controller.signal)
        : api.attachmentPreview(name, controller.signal);
      return request.then(
        r => { if (!controller.signal.aborted) setSrc(r.data); },
        () => { if (!controller.signal.aborted) setFailed(true); },
      );
    };
    const observer = typeof IntersectionObserver === 'undefined' ? null :
      new IntersectionObserver(entries => {
        if (entries.some(e => e.isIntersecting)) { observer?.disconnect(); void load(); }
      }, { rootMargin: '200px' });
    if (observer && element.current) observer.observe(element.current);
    else void load();
    return () => { observer?.disconnect(); controller.abort(); };
  }, [name, session]);
  if (session && failed) return null;
  if (session && !src) return <span ref={element} className="tx-preview" />;
  const label = session ? t('tx.imagePreview', { path: name }) : t('composer.imageAlt') + ' ' + (index + 1);
  return <span ref={element} className={session ? 'tx-thumbnail tx-preview' : 'tx-thumbnail'} aria-busy={!src && !failed}>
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

export function DraftAttachments({ images, remove }: { images: DraftImage[]; remove: (id: number) => void }) {
  const { t } = useT();
  return (
    <ul className="attach-strip" aria-label={t('composer.attach')}>
      {images.map((img, index) => !img.path ? <li key={img.id} className="attach-pending" aria-busy="true" /> : (
        <li key={img.id} className={attachedFilename(img.path) ? 'attach-file' : undefined}>
          {attachedFilename(img.path) ? <span title={attachedFilename(img.path)}><FileText size={16} />{attachedFilename(img.path)}</span> : img.preview ? <img src={img.preview} alt={t('composer.imageAlt')} /> :
            <Thumbnail name={img.path.split(/[\\/]/).at(-1)!} index={index} />}
          <button
            type="button"
            className="attach-remove"
            aria-label={t('composer.removeImage')}
            title={t('composer.removeImage')}
            onClick={() => remove(img.id)}
          >
            <X size={12} aria-hidden="true" />
          </button>
        </li>
      ))}
    </ul>
  );
}
