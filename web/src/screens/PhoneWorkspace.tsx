import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ArrowLeft } from 'lucide-react';
import { Sidebar } from '../components/Sidebar';
import { ApprovalsBar } from '../components/Approvals';
import { NoticesBar } from '../components/NoticesBar';
import { Button } from '../components/common';
import { Skeleton, StateCard } from '../components/ui';
import { useT } from '../i18n';
import { allSessions, sessionKey } from '../lib/status';
import { headlineWindow, modelName, rankedAccounts } from '../lib/format';
import { openHash, parseOpenKey } from '../lib/route';
import { phoneMode } from '../lib/phone';
import { ApiError } from '../api';
import { useData, usePhoneApprovals, useSessionMeta, useSettings } from '../state/app';
import type { PaneRef } from '../types';
import type { PaneAccount } from '../components/Pane';

const Pane = lazy(() => import('../components/Pane').then(m => ({ default: m.Pane })));
const NewSession = lazy(() => import('../components/NewSessionDialog').then(m => ({ default: m.NewSessionDialog })));
const noop = () => {};
const NO_NUMBERS = new Map<string, number>();

/**
 * A phone has two screens, not a desktop grid with most of its panes hidden.
 * The hash makes reload/notification links and browser Back work naturally.
 * Keep the last conversation mounted when returning to the list (draft and
 * scroll position survive), but stop its network work until it is visible again.
 */
export function PhoneWorkspace({ openParam, solo }: { openParam: string | null; solo?: string | null }) {
  const { t } = useT();
  const { board, dashboard } = useData();
  const { settings, loaded, saveError } = useSettings();
  const { approvals, verified } = usePhoneApprovals();
  const { meta } = useSessionMeta();
  const requested = useMemo(() => parseOpenKey(openParam ?? solo ?? null), [openParam, solo]);
  const [last, setLast] = useState(requested);
  if (requested && (!last || sessionKey(requested) !== sessionKey(last))) setLast(requested);
  const selected = requested ?? last;
  const conversation = Boolean(requested);
  const selectedKey = selected ? sessionKey(selected) : null;
  const revoked = phoneMode() && board.error instanceof ApiError && [401, 404].includes(board.error.status);
  const ready = !revoked && (!phoneMode() || loaded && verified && !board.error);
  const sessions = useMemo(() => revoked ? [] : allSessions(board.data).map(s => {
    const title = meta[sessionKey(s)]?.title?.trim();
    return title ? { ...s, title } : s;
  }), [board.data, meta, revoked]);
  const sessionsRef = useRef(sessions);
  sessionsRef.current = sessions;
  const getSessions = useCallback(() => sessionsRef.current, []);
  const folders = useMemo(() => [...new Set(sessions.slice().sort((a, b) =>
    (b.updated_at ?? '').localeCompare(a.updated_at ?? '')).flatMap(s => s.cwd ? [s.cwd] : []))], [sessions]);
  const session = sessions.find(s => sessionKey(s) === selectedKey);
  const account = useMemo<PaneAccount | null>(() => {
    const data = dashboard.data;
    if (!session || !data) return null;
    const found = rankedAccounts(data.accounts, data.recommendations).find(a => a.provider === session.provider);
    return found ? { name: modelName(found, data.accounts, settings.privacy.mask),
      five: headlineWindow(found.windows).win?.remaining_percent ?? null, plan: found.plan, windows: found.windows } : null;
  }, [session, dashboard.data, settings.privacy.mask]);
  const [creating, setCreating] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const lastScreen = useRef(conversation);
  const back = useCallback(() => {
    // Return to the list without adding a second copy of the same list to history.
    if (history.state?.phoneList === true) history.back();
    else {
      history.replaceState(null, '', '#/');
      window.dispatchEvent(new Event('hashchange'));
    }
  }, []);
  // Tag an entry we pushed from the list. Deep links / reloads still have a
  // meaningful Back-to-list button even when the previous page is external.
  const openFromList = useCallback((ref: PaneRef) => {
    const current = new URLSearchParams(location.hash.split('?')[1]);
    if (parseOpenKey(current.get('open') ?? current.get('solo'))) {
      history.replaceState(history.state, '', openHash(ref.provider, ref.id));
      window.dispatchEvent(new Event('hashchange'));
      return;
    }
    history.pushState({ phoneList: true }, '', openHash(ref.provider, ref.id));
    window.dispatchEvent(new Event('hashchange'));
  }, []);
  const currentKey = useRef(selectedKey);
  currentKey.current = selectedKey;
  const switchPane = useCallback((_index: number, ref: PaneRef) => {
    if (selectedKey !== currentKey.current) return;
    // A session send can return a new branch. Keep the current history entry
    // associated with that branch, instead of navigating back to an old one.
    history.replaceState(history.state, '', openHash(ref.provider, ref.id));
    window.dispatchEvent(new Event('hashchange'));
  }, [selectedKey]);
  useEffect(() => {
    if (lastScreen.current === conversation) return;
    lastScreen.current = conversation;
    if (conversation) document.querySelector<HTMLElement>('.phone-stack .phone-back')?.focus({ preventScroll: true });
    else document.querySelector<HTMLElement>('.phone-stack .sidebar [aria-current="true"]')?.focus({ preventScroll: true });
  }, [conversation]);

  const backHeader = <header className="phone-conversation-nav">
    <Button className="phone-back" type="button" onClick={back}>
      <ArrowLeft size={19} aria-hidden="true" /> {t('phoneApp.sessions')}
    </Button>
  </header>;
  return <div className={`app phone-stack${conversation ? ' is-conversation' : ''}`}>
    {board.error && board.data && !revoked && <p className="banner" role="status">{t('state.reconnecting')}</p>}
    {phoneMode() && board.data && !verified && !board.error && <p className="banner" role="status">{t('phoneApp.updating')}</p>}
    {saveError && <p className="banner inline-error" role="alert">{t('common.failed', { msg: saveError })}</p>}
    {!revoked && (phoneMode() ? <ApprovalsBar remoteList={approvals} /> : <ApprovalsBar />)}
    {phoneMode() && !revoked && <NoticesBar onOpen={openFromList} />}
    <div className="workspace phone-stack-body">
      <Sidebar open narrow stack active={!conversation} canCreate={ready} onToggle={noop}
        sessions={sessions} loading={board.loading} paneNumbers={NO_NUMBERS} focusedKey={selectedKey}
        focusNo={1} canSplit={false} hiddenDone={revoked ? 0 : board.data?.hidden_done ?? 0}
        searchRef={searchRef} onOpen={openFromList} onOpenNew={openFromList} onOpenWindow={noop} onDragStart={noop}
        libraryView={null} onNewSession={() => setCreating(true)} onPalette={noop} onLibrary={noop} />
      {!conversation && board.error && !board.data && !revoked && <div className="phone-list-status">
        <StateCard tone="error" title={t('state.offlineTitle')} body={t('state.offlineBody')}
          action={{ label: t('common.retry'), onClick: board.refresh }} />
      </div>}
      <main id="main" className="panes-wrap phone-conversation" hidden={!conversation} inert={!conversation}>
        {(!selected || revoked) && backHeader}
        {selected && !revoked && <div className="panes">
          <Suspense fallback={<div className="phone-loading-chat">{backHeader}<div className="center-state"><Skeleton lines={5} /></div></div>}>
            <Pane key={selectedKey} paneRef={selected} session={session} getSessions={getSessions}
              index={0} count={1} focused showDock showClose={false} account={account}
              boardReady={Boolean(board.data) && !board.loading} refreshBoard={board.refresh}
              drag={null} onFocus={noop} onClose={back} onSwitch={switchPane} onOpenBranch={openFromList}
              phoneActive={conversation} phoneReady={ready} onBack={back} />
          </Suspense>
        </div>}
      </main>
      {creating && <Suspense fallback={<div className="center-state"><Skeleton lines={2} /></div>}>
        <NewSession folders={folders} onClose={() => setCreating(false)} onOpen={ref => {
          setCreating(false); openFromList(ref); board.refresh();
        }} />
      </Suspense>}
    </div>
  </div>;
}
