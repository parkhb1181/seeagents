import { useT, type I18n } from '../i18n';
import { api } from '../api';
import { archiveChange, restoreArchive, type ArchiveSession } from '../lib/archive';
import type { SessionMeta } from '../types';
import { Button } from './common';
import type { MenuItem } from './Menu';
import { Dialog } from './ui';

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

export function SessionNameDialog({
  name, onSave, onClose,
}: {
  name: string;
  onSave: (name: string) => void;
  onClose: () => void;
}) {
  const { t } = useT();
  return (
    <Dialog title={t('sidebar.rename')} onClose={onClose}>
      <form onSubmit={e => {
        e.preventDefault();
        onSave(String(new FormData(e.currentTarget).get('name') ?? '').trim());
        onClose();
      }}>
        <label className="field">
          <span>{t('sidebar.renameLabel')}</span>
          <input className="input" name="name" data-dialog-initial defaultValue={name} onFocus={e => e.currentTarget.select()} />
        </label>
        <div className="btn-row">
          <Button type="submit">{t('common.save')}</Button>
          <Button type="button" onClick={onClose}>{t('common.cancel')}</Button>
        </div>
      </form>
    </Dialog>
  );
}
