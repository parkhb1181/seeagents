import { useState } from 'react';
import { useT } from '../i18n';
import { useSettings } from '../state/app';
import { Button } from './common';
import { Dialog } from './ui';

export type PinGroupAction = { kind: 'move'; key: string } | { kind: 'edit'; id: string } | { kind: 'create' };

export function PinGroupDialog({ action, onClose }: { action: PinGroupAction; onClose: () => void }) {
  const { settings, patch } = useSettings();
  const { t } = useT();
  const groups = settings.pinGroups ?? {};
  const [name, setName] = useState(action.kind === 'edit' ? groups[action.id]?.name ?? '' : '');
  const [creating, setCreating] = useState(action.kind === 'create');
  const move = (group: string) => {
    if (action.kind === 'move') patch({ sessionMeta: { [action.key]: { pinGroup: group, pinned: true } } });
    onClose();
  };
  const current = action.kind === 'move' ? settings.sessionMeta?.[action.key]?.pinGroup : '';
  if (action.kind === 'move' && !creating) {
    return <Dialog title={t('pinGroups.move')} onClose={onClose}>
      <div className="pin-group-choices">
        {[['', t('pinGroups.none')], ...Object.entries(groups).flatMap(([id, group]) => group ? [[id, group.name]] : [])].map(([id, label]) =>
          <button className="pin-choice" type="button" key={id} aria-pressed={(current || '') === id} onClick={() => move(id)}>{label}</button>)}
        <Button onClick={() => setCreating(true)}>{t('pinGroups.create')}</Button>
      </div>
    </Dialog>;
  }
  const remove = () => {
    if (action.kind !== 'edit') return;
    const members = Object.entries(settings.sessionMeta ?? {}).filter(([, m]) => m.pinGroup === action.id);
    patch({ pinGroups: { [action.id]: null }, sessionMeta: Object.fromEntries(members.map(([key]) => [key, { pinGroup: '' }])) });
    onClose();
  };
  return <Dialog title={t(action.kind === 'edit' ? 'pinGroups.edit' : 'pinGroups.create')} onClose={onClose}>
    <form className="pin-group-form" onSubmit={e => {
      e.preventDefault();
      if (!name.trim()) return;
      const id = action.kind === 'edit' ? action.id : crypto.randomUUID();
      patch({ pinGroups: { [id]: { name: name.trim() } },
        ...(action.kind === 'move' ? { sessionMeta: { [action.key]: { pinned: true, pinGroup: id } } } : {}) });
      onClose();
    }}>
      <label>{t('pinGroups.name')}<input data-dialog-initial required maxLength={100} value={name} onChange={e => setName(e.target.value)} /></label>
      <div className="pin-group-buttons">
        {action.kind === 'edit' && <Button type="button" onClick={remove}>{t('pinGroups.remove')}</Button>}
        <Button type="submit" disabled={!name.trim()}>{t('common.save')}</Button>
      </div>
    </form>
  </Dialog>;
}
