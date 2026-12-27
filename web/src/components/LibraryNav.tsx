import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { paletteKeys } from './Shortcuts';
import { useT } from '../i18n';

// The library's entry points, on first paint in the sidebar; the pages themselves
// (Library.tsx) load when one is opened.

export type LibraryView = 'search' | 'artifacts' | 'scheduled' | 'plugins' | 'usage';

let searchSeed = '';
export const SEARCH_SEED_EVENT = 'seeagents:search-seed';

/** Words typed in the sidebar's session filter, handed to the conversation search it opens. */
export function seedSearch(q: string) {
  searchSeed = q;
  window.dispatchEvent(new Event(SEARCH_SEED_EVENT));
}

/** The seeded words, once: the search page starts with them. */
export function takeSearchSeed(): string {
  const q = searchSeed;
  searchSeed = '';
  return q;
}

const MORE_KEY = 'seeagents.sidebar.more';

/** The sidebar's top menu: new session, the phone once it is on under Labs, the rest under "More" (open or folded
 *  as last left). Search is the filter box below it; usage sits with the limits. */
export function SidebarNav({
  active,
  phone,
  mobileOpen = false,
  onNew,
  onView,
  onPalette,
}: {
  active: LibraryView | null;
  phone: boolean;
  mobileOpen?: boolean;
  onNew: () => void;
  onView: (view: LibraryView) => void;
  onPalette: () => void;
}) {
  const { t } = useT();
  const [opened, setOpened] = useState(() => {
    try { return localStorage.getItem(MORE_KEY) === '1'; } catch { return false; }
  });
  const more = opened || active === 'artifacts' || active === 'scheduled' || active === 'plugins';
  const toggleMore = () => {
    setOpened(!more);
    try { localStorage.setItem(MORE_KEY, more ? '0' : '1'); } catch { /* Holds for this page. */ }
  };
  const item = (view: LibraryView, label: string) => (
    <li>
      <button
        type="button"
        className={`nav-item nav-sub${active === view ? ' on' : ''}`}
        aria-current={active === view ? 'page' : undefined}
        onClick={() => onView(view)}
      >
        <span>{label}</span>
      </button>
    </li>
  );
  return (
    <ul className="sidebar-nav">
      <li>
        <button type="button" className="nav-item" onClick={onNew}>
          <span>{t('library.new')}</span>
        </button>
      </li>
      {phone && <li>
        <a href="#/mobile" className={`nav-item${mobileOpen ? ' on' : ''}`} aria-current={mobileOpen ? 'page' : undefined}>
          <span>{t('mobile.title')}</span>
        </a>
      </li>}
      <li>
        <button type="button" className="nav-item" aria-expanded={more} onClick={toggleMore}>
          <span>{t('library.moreViews')}</span>
          <ChevronRight size={12} className="group-chev" aria-hidden="true" />
        </button>
      </li>
      {more && <>
        <li>
          <button type="button" className="nav-item nav-sub" title={t('palette.hint', { shortcut: paletteKeys.join('+') })} aria-keyshortcuts="Control+Shift+P Meta+Shift+P" onClick={onPalette}>
            <span>{t('palette.title')}</span>
          </button>
        </li>
        {item('artifacts', t('library.artifacts'))}
        {item('scheduled', t('library.scheduled'))}
        {item('plugins', t('library.plugins'))}
      </>}
    </ul>
  );
}
