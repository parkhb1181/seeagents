import { IconButton } from './common';
import { X } from 'lucide-react';
import { useT } from '../i18n';
import type { BoardProvider, PaneRef } from '../types';
import { UsageView } from './UsageView';
import type { LibraryView } from './LibraryNav';
import { SearchView } from './SearchView';
import { ArtifactsView } from './ArtifactsView';
import { ScheduledView } from './ScheduledView';
import { PluginsView } from './PluginsView';

export type { LibraryView } from './LibraryNav';
export { ScheduleForm } from './ScheduledView';

/** Main-area page for one library view (the panes come back on close). */
export function LibraryPanel({
  view,
  folders,
  onClose,
  onOpenSession,
  onUseFile,
}: {
  view: LibraryView;
  folders: string[];
  onClose: () => void;
  /** `message`: the key of the one to open it at. */
  onOpenSession: (ref: PaneRef, message?: string) => void;
  onUseFile?: (provider: BoardProvider, file: { path: string; cwd: string }) => void;
}) {
  const { t } = useT();
  const title = {
    search: t('library.search'),
    artifacts: t('library.artifacts'),
    scheduled: t('library.scheduled'),
    plugins: t('library.plugins'),
    usage: t('usage.title'),
  }[view];
  return (
    <section className="library" aria-label={title}>
      <header className="library-head">
        <h1>{title}</h1>
        <span className="grow" />
        <IconButton label={t('common.close')} onClick={onClose}>
          <X size={16} aria-hidden="true" />
        </IconButton>
      </header>
      <div className={`library-body${view === 'usage' ? ' usage-body' : ''}`}>
        {view === 'search' && <SearchView onOpenSession={onOpenSession} />}
        {view === 'artifacts' && <ArtifactsView onOpenSession={onOpenSession} onUse={onUseFile} />}
        {view === 'scheduled' && <ScheduledView folders={folders} />}
        {view === 'plugins' && <PluginsView />}
        {view === 'usage' && <UsageView />}
      </div>
    </section>
  );
}
