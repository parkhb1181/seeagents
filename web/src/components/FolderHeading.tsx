import { Archive, ChevronRight, Folder, GitBranch, MoreHorizontal, Pin } from 'lucide-react';
import { useState } from 'react';
import { maskEmails } from '../lib/format';
import { useSettings } from '../state/app';
import { useT } from '../i18n';
import type { AgentStatus } from '../types';
import { Menu } from './Menu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';
import { StatusDot } from './ui';

export type FolderMode = 'archived' | 'hidden' | null;
export type ChangeFolder = (key: string, mode: FolderMode) => void;

export function FolderHeading({ folderKey, title, count, top, open, onToggle, onChange, onWorktrees, mode }: {
  folderKey: string; title: string; count?: number; top?: AgentStatus; open: boolean;
  onToggle: () => void; onChange: ChangeFolder; onWorktrees?: (cwd: string) => void; mode?: FolderMode;
}) {
  const { t } = useT();
  const [anchor, setAnchor] = useState<MenuAnchor>();
  const context = useSessionContextMenu((_, next) => setAnchor(next));
  const cwd = folderKey.startsWith('project:') ? folderKey.slice(8) : '';
  const { settings: { privacy, pinnedFolders }, patch } = useSettings();
  const pinned = pinnedFolders?.[folderKey] != null;
  const togglePin = () => patch({ pinnedFolders: { [folderKey]: pinned ? null : Date.now() } });
  const mask = privacy.mask || privacy.redactSecrets;
  const name = maskEmails(title, mask);
  const pinLabel = t(pinned ? 'sidebar.unpinFolder' : 'sidebar.pinFolder', { title: name });
  const label = t('sidebar.rowMenu', { title: name });
  return <h2 className="wt-folder-head">
    <button type="button" title={maskEmails(cwd || title, mask)} aria-expanded={open}
      {...context.bindings(folderKey)} onKeyDown={e => context.onKeyDown(folderKey, e)}
      onClick={() => { if (!context.wasHeld(folderKey)) onToggle(); }}>
      {mode === 'archived' ? <Archive size={13} /> : <Folder size={13} />}
      <span className="group-title">{name}</span>
      {/* Open, its rows show their own marks. */}
      {!open && (top === 'needs' || top === 'failed' || top === 'running') && <StatusDot status={top} size={6} />}
      {count !== undefined && <span className="count">{count}</span>}
      <ChevronRight size={12} className="group-chev" aria-hidden="true" />
    </button>
    {!mode && <button type="button" className="wt-folder-button folder-pin" aria-label={pinLabel} title={pinLabel}
      aria-pressed={pinned} onClick={togglePin}>
      <Pin size={13} aria-hidden="true" />
    </button>}
    <button type="button" className="wt-folder-button" aria-label={label} aria-haspopup="menu" aria-expanded={!!anchor}
      onClick={e => anchor ? setAnchor(undefined) : context.open(folderKey, { element: e.currentTarget })}>
      <MoreHorizontal size={14} />
    </button>
    {anchor && <Menu anchor={anchor} label={label} align={anchor.point ? 'left' : 'right'} onClose={() => setAnchor(undefined)} items={[
      ...(!mode ? [{ key: 'pin', label: pinLabel, onSelect: togglePin }] : []),
      ...(mode ? [{ key: 'restore', label: t('sidebar.restoreFolder'), onSelect: () => onChange(folderKey, null) }] : []),
      ...(mode !== 'hidden' ? [{ key: 'hide', label: t('sidebar.hideFolder'), onSelect: () => onChange(folderKey, 'hidden') }] : []),
      ...(mode !== 'archived' ? [{ key: 'archive', label: t('sidebar.archiveFolder'), onSelect: () => onChange(folderKey, 'archived') }] : []),
      ...(cwd && onWorktrees ? [{ key: 'worktrees', label: <><GitBranch size={13} /> {t('worktrees.title')}</>, onSelect: () => onWorktrees(cwd) }] : []),
    ]} />}
  </h2>;
}
