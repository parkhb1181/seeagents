import { useT, type I18n } from '../i18n';
import { api } from '../api';
import { archiveChange, restoreArchive, type ArchiveSession } from '../lib/archive';
import type { SessionMeta } from '../types';
import { useRef } from 'react';
import type { MenuItem } from './Menu';

type Actions = {
  update: (change: SessionMeta) => void;
  rename: () => void;
  openFolder?: () => void;
};

/** Same metadata actions for recent sessions, history and open tabs. */
export function sessionMenuItems(
  t: I18n['t'], session: ArchiveSession, meta: SessionMeta, actions: Actions,
): MenuItem[] {
  return [
    {
      key: 'pin', label: t(meta.pinned ? 'sidebar.unpin' : 'sidebar.pin'), shortcut: 'p',
      onSelect: () => actions.update(meta.pinned ? { pinned: false } : { pinned: true, archived: false, pinOrder: Date.now() }),
    },
    { key: 'rename', label: t('sidebar.rename'), shortcut: 'r', onSelect: actions.rename },
    ...(actions.openFolder ? [{ key: 'folder', label: t('sidebar.openFolder'), onSelect: actions.openFolder }] : []),
    {
      key: 'archive', separator: true, label: t(meta.archived ? 'sidebar.unarchive' : 'sidebar.archive'), shortcut: 'h',
      onSelect: () => actions.update(meta.archived ? restoreArchive() : archiveChange(session)),
    },
  ];
}

export function openSessionFolder(session: ArchiveSession, report: (message: string) => void) {
  void api.openSessionFolder(session.provider, session.id).catch(e => report(e instanceof Error ? e.message : String(e)));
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
