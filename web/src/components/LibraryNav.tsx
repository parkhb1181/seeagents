import type { ReactNode } from 'react';
import { BarChart3, Clock, Copy, Plug, Plus, Search, Smartphone } from 'lucide-react';
import { useT } from '../i18n';

// The library's entry points, on first paint in the sidebar; the pages themselves
// (Library.tsx) load when one is opened.

export type LibraryView = 'search' | 'artifacts' | 'scheduled' | 'plugins' | 'usage';

/** The sidebar's top menu: new session, search, artifacts, scheduled, plugins. */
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
      {item('search', <Search size={16} aria-hidden="true" />, t('library.search'))}
      {item('artifacts', <Copy size={16} aria-hidden="true" />, t('library.artifacts'))}
      {item('scheduled', <Clock size={16} aria-hidden="true" />, t('library.scheduled'))}
      {item('plugins', <Plug size={16} aria-hidden="true" />, t('library.plugins'))}
      {item('usage', <BarChart3 size={16} aria-hidden="true" />, t('usage.title'))}
      <li>
        <a href="#/mobile" className="nav-item">
          <Smartphone size={16} aria-hidden="true" />
          <span>{t('mobile.title')}</span>
        </a>
      </li>
    </ul>
  );
}
