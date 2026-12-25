import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import type { DraftImage } from '../lib/composerDraft';
import { FileText, X } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { sessionKey } from '../lib/status';
import type { PaneRef } from '../types';
import { attachedFilename, isLocalImage, messageAttachments, messageImagePaths } from '../lib/attach';
import { RichText } from './ui';

export const ImageSessionContext = createContext<{ session: PaneRef | null; streaming?: string }>({ session: null });

/** Whether an image of this message is, or may still be, shown as a preview below it. */
type Previewed = (path: string) => boolean;
const none: Previewed = () => false;
export const PreviewedContext = createContext<Previewed>(none);

/** An image in a message, told in words where it has no preview. */
export function ImageText({ target, text }: { target: string; text: string }) {
  return useContext(PreviewedContext)(target) ? null : text;
}

/** A recorded message with its previews. Apart from `Markdown`, which is not parsed again for them. */
export function WithPreviews({ text, blockKey, children }: { text: string; blockKey: string; children: ReactNode }) {
  const { streaming } = useContext(ImageSessionContext);
  const [previewed, onFailed] = usePreviewed(text, streaming === blockKey);
  return <PreviewedContext.Provider value={previewed}>
    {children}
    <AgentImages text={text} blockKey={blockKey} onFailed={onFailed} />
  </PreviewedContext.Provider>;
}

/**
 * Which images of a message are previewed: none on a phone, not one that failed to load.
 * While the message is still being written every image that could have a preview counts.
 */
export function usePreviewed(text: string, writing: boolean): [Previewed, (path: string) => void] {
  const { session } = useContext(ImageSessionContext);
  const [failed, setFailed] = useState<string[]>([]);
  const onFailed = useCallback((path: string) => setFailed(all => all.includes(path) ? all : [...all, path]), []);
  const shows = session !== null && !phoneMode();
  const settled = shows && !writing ? text : null;
  const previewed = useMemo<Previewed>(() => {
    if (!shows) return none;
    if (settled === null) return isLocalImage;
    const paths = messageImagePaths(settled);
    return path => paths.includes(path) && !failed.includes(path);
  }, [shows, settled, failed]);
  return [previewed, onFailed];
}

export function AgentImages({ text, blockKey, onFailed }: { text: string; blockKey?: string; onFailed?: (path: string) => void }) {
  const { session, streaming } = useContext(ImageSessionContext);
  if (!session || phoneMode() || (blockKey && streaming === blockKey)) return null;
  return messageImagePaths(text).map((name, index) =>
    <Thumbnail key={sessionKey(session) + ':' + name} name={name} index={index} session={session} onFailed={onFailed} />);
}

export function Thumbnail({ name, index, session, onFailed }: { name: string; index: number; session?: PaneRef; onFailed?: (path: string) => void }) {
  const { t } = useT();
  const element = useRef<HTMLSpanElement>(null);
  const [src, setSrc] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => { if (failed) onFailed?.(name); }, [failed, name, onFailed]);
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
