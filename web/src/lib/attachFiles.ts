import { deliverUpload, uploadEnded, uploadStarted } from './composerDraft';
import { useState, type DragEvent } from 'react';
import { api } from '../api';
import type { TFn } from '../i18n';
import { errorText } from './apiError';
import { imageForUpload, MAX_FILE_BYTES, PHONE_MAX_BYTES } from './attach';
import type { DraftImage } from './composerDraft';

/** Files one message can carry. */
export const MAX_ATTACHMENTS = 6;

/**
 * Upload files pasted, dropped or picked for a message, as part of its draft: each is in
 * the list at once (without a path) and leaves it again when it cannot be attached.
 */
export function attachFiles(files: File[], { draft, shown, directory = false, onPhone, current, update, fail, t }: {
  /** The draft they go into, and whether the box they were dropped on still shows it. */
  draft: string;
  shown: () => boolean;
  /** A folder was dropped with them. */
  directory?: boolean;
  onPhone: boolean;
  /** The draft's attachments now. */
  current: () => DraftImage[];
  update: (change: (list: DraftImage[]) => DraftImage[]) => void;
  fail: (text: string) => void;
  t: TFn;
}) {
  const accepted = files.slice(0, Math.max(0, MAX_ATTACHMENTS - current().length));
  if (accepted.length < files.length) fail(t('composer.imagesSkipped', { n: files.length - accepted.length }));
  else if (directory) fail(t('composer.folderDrop'));
  for (const file of accepted) {
    const picture = /^(?:image\/(?:png|jpeg|gif|webp|bmp|avif))$/i.test(file.type)
      || /\.(png|jpe?g|gif|webp|bmp|avif)$/i.test(file.name) || onPhone && file.type.startsWith('image/');
    if (!picture && (onPhone || file.size > MAX_FILE_BYTES)) {
      fail(t(onPhone ? 'composer.phoneImages' : 'composer.fileTooLarge', { name: file.name }));
      continue;
    }
    const id = nextId(current());
    update(list => [...list, { id, path: '', preview: '' }]);
    const upload = picture
      ? imageForUpload(file, onPhone ? PHONE_MAX_BYTES : 8 * 1024 * 1024)
        .catch(() => Promise.reject(new Error(t('composer.imageUnreadable'))))
        .then(async preview => ({ path: (await api.attachImage(preview)).path, preview }))
      : api.attachFile(file).then(({ path }) => ({ path, preview: '' }));
    uploadStarted(draft);
    upload.then(
      result => {
        const wanted = uploadEnded(draft);
        // Taken out before the box went away: not wanted either.
        if (!shown()) { if (wanted && current().some(item => item.id === id)) deliverUpload(draft, { id, ...result }); return; }
        update(list => list.map(item => item.id === id && !item.path ? { id, ...result } : item));
      },
      (e: unknown) => {
        uploadEnded(draft);
        if (!shown()) return;
        update(list => list.filter(item => item.id !== id || item.path));
        fail(t('composer.attachFailed', { msg: errorText(t, e) }));
      },
    );
  }
}

let last = 0;
/** Never one used before: an upload that ends late must not find another file under it. */
export const nextId = (list: DraftImage[]) => (last = Math.max(last, ...list.map(image => image.id)) + 1);

/** Files dragged over an element and dropped on it. The page never opens them itself. */
export function useFileDrop(enabled: () => boolean, onFiles: (files: File[], directory: boolean) => void) {
  const [over, setOver] = useState(false);
  const ours = (e: DragEvent<HTMLElement>) =>
    Array.from(e.dataTransfer.types).includes('Files') && e.currentTarget.contains(e.target as Node);
  return { over, handlers: {
    onDragOver: (e: DragEvent<HTMLElement>) => {
      if (!ours(e)) return;
      e.preventDefault();
      const can = enabled();
      e.dataTransfer.dropEffect = can ? 'copy' : 'none';
      if (over !== can) setOver(can);
    },
    onDragLeave: (e: DragEvent<HTMLElement>) => {
      if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver(false);
    },
    onDrop: (e: DragEvent<HTMLElement>) => {
      if (!ours(e)) return;
      e.preventDefault();
      setOver(false);
      if (!enabled()) return;
      const items = Array.from(e.dataTransfer.items ?? []).filter(item => item.kind === 'file');
      const files: File[] = [];
      let directory = false;
      for (const item of items) {
        if (item.webkitGetAsEntry?.()?.isDirectory) directory = true;
        else { const file = item.getAsFile(); if (file) files.push(file); }
      }
      onFiles(files.length || directory ? files : Array.from(e.dataTransfer.files), directory);
    },
  } };
}
