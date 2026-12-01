import type { ReactNode } from 'react';
import { Clock, Copy, Plug, Plus, Smartphone } from 'lucide-react';
import { useT } from '../i18n';

// The library's entry points, on first paint in the sidebar; the pages themselves
// (Library.tsx) load when one is opened.

export type LibraryView = 'search' | 'artifacts' | 'scheduled' | 'plugins' | 'usage';

let searchSeed = '';

/** Words typed in the sidebar's session filter, handed to the conversation search it opens. */
export function seedSearch(q: string) {
  searchSeed = q;
}

/** The seeded words, once: the search page starts with them. */
export function takeSearchSeed(): string {
  const q = searchSeed;
  searchSeed = '';
  return q;
}

/** The sidebar's top menu: new session, artifacts, scheduled, plugins, phone. Search is
 *  the filter box below it (Enter searches the conversations); usage sits with the limits. */
export function SidebarNav({
  active,
  onNew,
  onView,
}: {
  active: LibraryView | null;
  onNew: () => void;
  onView: (view: LibraryView) => void;
}) {
  const { t } = useT();
  const item = (view: LibraryView, icon: ReactNode, label: string) => (
    <li>
      <button
        type="button"
        className={`nav-item${active === view ? ' on' : ''}`}
        aria-current={active === view ? 'page' : undefined}
        onClick={() => onView(view)}
      >
        {icon}
        <span>{label}</span>
      </button>
    </li>
  );
  return (
    <ul className="sidebar-nav">
      <li>
        <button type="button" className="nav-item" onClick={onNew}>
          <Plus size={16} aria-hidden="true" />
          <span>{t('library.new')}</span>
        </button>
      </li>
      {item('artifacts', <Copy size={16} aria-hidden="true" />, t('library.artifacts'))}
      {item('scheduled', <Clock size={16} aria-hidden="true" />, t('library.scheduled'))}
      {item('plugins', <Plug size={16} aria-hidden="true" />, t('library.plugins'))}
      <li>
        <a href="#/mobile" className="nav-item">
          <Smartphone size={16} aria-hidden="true" />
          <span>{t('mobile.title')}</span>
        </a>
      </li>
    </ul>
  );
}
