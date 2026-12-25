import { useT, type I18n } from '../i18n';
import { api } from '../api';
import { downloadBlob } from '../lib/actions';
import { errorText } from '../lib/apiError';
import { archiveChange, restoreArchive, type ArchiveSession } from '../lib/archive';
import type { SessionMeta } from '../types';
import { useRef } from 'react';
import type { MenuItem } from './Menu';

type Actions = {
  update: (change: SessionMeta) => void;
  rename: () => void;
  reportLocalError?: (message: string) => void;
};

/** Same metadata actions for recent sessions, history and open tabs. */
export function sessionMenuItems(
  t: I18n['t'], session: ArchiveSession, meta: SessionMeta, actions: Actions,
): MenuItem[] {
  const report = actions.reportLocalError;
  return [
    {
      key: 'pin', label: t(meta.pinned ? 'sidebar.unpin' : 'sidebar.pin'), shortcut: 'p',
      onSelect: () => actions.update(meta.pinned ? { pinned: false } : { pinned: true, archived: false, pinOrder: Date.now() }),
    },
    { key: 'rename', label: t('sidebar.rename'), shortcut: 'r', onSelect: actions.rename },
    ...(report ? [
      { key: 'folder', label: t('sidebar.openFolder'), onSelect: () => {
        void api.openSessionFolder(session.provider, session.id).catch(e => report(errorText(t, e)));
      } },
      exportSessionItem(t, session, report),
    ] : []),
    {
      key: 'archive', separator: true, label: t(meta.archived ? 'sidebar.unarchive' : 'sidebar.archive'), shortcut: 'h',
      onSelect: () => actions.update(meta.archived ? restoreArchive() : archiveChange(session)),
    },
  ];
}

export function exportSessionItem(t: I18n['t'], session: ArchiveSession, report: (message: string) => void): MenuItem {
  return {
    key: 'export', label: t('sidebar.exportMarkdown'),
    onSelect: () => api.exportSession(session.provider, session.id)
      .then(({ blob, filename }) => downloadBlob(blob, filename))
      .catch(e => report(errorText(t, e))),
  };
}

export function SessionNameInput({ name, onSave, onClose }: {
  name: string;
  onSave: (name: string) => void;
  onClose: () => void;
}) {
  const { t } = useT();
  const original = useRef(name);
  const finished = useRef(false);
  const finish = (input: HTMLInputElement, save: boolean, restoreFocus: boolean) => {
    if (finished.current) return;
    finished.current = true;
    const title = input.value.trim();
    if (save && title !== original.current.trim()) onSave(title);
    const parent = input.parentElement;
    onClose();
    if (restoreFocus) requestAnimationFrame(() =>
      parent?.querySelector<HTMLButtonElement>('.row-main, .tab-main, .pane-title')?.focus({ preventScroll: true }));
  };
  return <input className="input rename-input" aria-label={t('sidebar.renameLabel')}
    defaultValue={original.current} autoFocus onFocus={e => e.currentTarget.select()}
    onPointerDown={e => e.stopPropagation()} onMouseDown={e => e.stopPropagation()}
    onBlur={e => finish(e.currentTarget, true, false)}
    onKeyDown={e => {
      e.stopPropagation();
      if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
      if (e.key === 'Enter' || e.key === 'Escape') {
        e.preventDefault();
        finish(e.currentTarget, e.key === 'Enter', true);
      }
    }} />;
}
