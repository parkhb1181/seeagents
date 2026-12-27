import { conversationMap, headsOnly } from '../lib/conversations';
import { refreshErrorStatus, usePoll } from '../lib/poll';
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ArrowLeft } from 'lucide-react';
import { Sidebar } from '../components/Sidebar';
import { ApprovalsBar, type ApprovalOrigin } from '../components/Approvals';
import { maskEmails } from '../lib/format';
import { NoticesBar } from '../components/NoticesBar';
import { Button } from '../components/common';
import { Skeleton, StateCard } from '../components/ui';
import { useT } from '../i18n';
import { allSessions, sessionKey } from '../lib/status';
import { openHash, parseOpenKey } from '../lib/route';
import { phoneMode } from '../lib/phone';
import { api, ApiError } from '../api';
import { useData, usePhoneApprovals, useSessionMeta, useSettings } from '../state/app';
import type { Approval, PaneRef } from '../types';

import { clearNewSessionDraft, isDraftPane, phoneDraftPane } from '../lib/draftPane';
import { newSessionDefaults } from '../lib/newSessionDefaults';
const Pane = lazy(() => import('../components/Pane').then(m => ({ default: m.Pane })));
const NewSession = lazy(() => import('../components/NewSessionDialog').then(m => ({ default: m.NewSessionPane })));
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
  const { board } = useData();
  const { settings, loaded, saveError } = useSettings();
  const { approvals, verified } = usePhoneApprovals();
  const { meta } = useSessionMeta();
  const requested = useMemo(() => parseOpenKey(openParam ?? solo ?? null), [openParam, solo]);
  const [last, setLast] = useState(requested);
  if (requested && (!last || sessionKey(requested) !== sessionKey(last))) setLast(requested);
  const selected = requested ?? (last && !isDraftPane(last) ? last : null);
  const conversation = Boolean(requested);
  const selectedKey = selected ? sessionKey(selected) : null;
  const revoked = phoneMode() && board.error instanceof ApiError && [401, 404].includes(board.error.status);
  const ready = !revoked && (!phoneMode() || loaded && verified && !board.error);
  const canCreate = ready && !(phoneMode() && settings.privacy.localSessionsOnly);
  const sessions = useMemo(() => revoked ? [] : allSessions(board.data).map(s => {
    const title = meta[sessionKey(s)]?.title?.trim();
    return title ? { ...s, title } : s;
  }), [board.data, meta, revoked]);
  // A desktop marks for its phones what its own work screen does not list; they get no links.
  const links = usePoll(api.conversationLinks, 15_000, { enabled: !phoneMode(), pauseWhenHidden: true });
  const chats = useMemo(() => conversationMap(links.data ?? []), [links.data]);
  const listed = useMemo(() => headsOnly(sessions, chats).filter(s => !s.unlisted), [sessions, chats]);
  const sessionsRef = useRef(sessions);
  sessionsRef.current = sessions;
  const getSessions = useCallback(() => sessionsRef.current, []);
  const folders = useMemo(() => [...new Set(sessions.slice().sort((a, b) =>
    (b.updated_at ?? '').localeCompare(a.updated_at ?? '')).flatMap(s => s.cwd ? [s.cwd] : []))], [sessions]);
  const session = sessions.find(s => sessionKey(s) === selectedKey);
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
  /** Two folders can have the same name: a request also names its session. */
  const approvalOrigin = (a: Approval): ApprovalOrigin | undefined => {
    const s = sessions.find(s => s.provider === a.provider && s.id === a.session_id);
    if (!s) return undefined;
    const mask = settings.privacy.mask || settings.privacy.redactSecrets;
    return { title: maskEmails(s.title || t('sidebar.untitled'), mask), open: () => openFromList({ provider: s.provider, id: s.id }) };
  };
  /** Whether the conversation `key` is still on screen (the list keeps the last one selected). */
  const showing = (key: string | null) => {
    const now = new URLSearchParams(location.hash.split('?')[1]);
    const open = parseOpenKey(now.get('open') ?? now.get('solo'));
    return Boolean(open && sessionKey(open) === key);
  };
  const switchPane = useCallback((_index: number, ref: PaneRef) => {
    if (!showing(selectedKey)) return;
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
    {board.error && board.data && !revoked && <p className="banner" role="status">{t(refreshErrorStatus(board.error))}</p>}
    {phoneMode() && board.data && !verified && !board.error && <p className="banner" role="status">{t('phoneApp.updating')}</p>}
    {saveError && <p className="banner inline-error" role="alert">{t('common.failed', { msg: saveError })}</p>}
    {!revoked && (phoneMode() ? <ApprovalsBar remoteList={approvals} origin={approvalOrigin} elsewhere={conversation} /> : <ApprovalsBar origin={approvalOrigin} elsewhere={conversation} />)}
    {phoneMode() && !revoked && <NoticesBar onOpen={openFromList} />}
    {phoneMode() && !revoked && !conversation && settings.privacy.localSessionsOnly && <p className="banner muted small" role="note">{t('phoneApp.localOnly')}</p>}
    <div className="workspace phone-stack-body">
      <Sidebar open narrow stack active={!conversation} canCreate={canCreate} onToggle={noop}
        sessions={listed} loading={board.loading} paneNumbers={NO_NUMBERS} focusedKey={selectedKey}
        focusNo={1} canSplit={false} hiddenDone={revoked ? 0 : board.data?.hidden_done ?? 0}
        searchRef={searchRef} onOpen={openFromList} onOpenNew={openFromList} onOpenWindow={noop} onDragStart={noop}
        libraryView={null} onNewSession={() => openFromList(phoneDraftPane(newSessionDefaults(settings).provider))} onPalette={noop} onLibrary={noop} />
      {!conversation && board.error && !board.data && !revoked && <div className="phone-list-status">
        <StateCard tone="error" title={t('state.offlineTitle')} body={t('state.offlineBody')}
          action={{ label: t('common.retry'), onClick: board.refresh }} />
      </div>}
      <main id="main" className="panes-wrap phone-conversation" hidden={!conversation} inert={!conversation}>
        {(!selected || revoked) && backHeader}
        {selected && !revoked && <div className="panes">
          <Suspense fallback={<div className="phone-loading-chat">{backHeader}<div className="center-state"><Skeleton lines={5} /></div></div>}>
            {isDraftPane(selected) ? <NewSession key={selected.id} draftId={selected.id} initialProvider={selected.provider}
              folders={folders} focused={conversation} enabled={canCreate} onClose={() => { clearNewSessionDraft(selected.id); back(); }} onOpen={ref => {
                if (ref.provider !== 'terminal') { if (showing(selectedKey)) openFromList(ref); board.refresh(); }
              }} /> : <Pane key={selectedKey} paneRef={selected} session={session} getSessions={getSessions}
              index={0} count={1} focused showClose={false}
              boardReady={Boolean(board.data) && !board.loading} refreshBoard={board.refresh}
              onFocus={noop} onClose={back} onSwitch={switchPane} onOpenBranch={noop}
              phoneActive={conversation} phoneReady={ready} onBack={back} />}
          </Suspense>
        </div>}
      </main>
    </div>
  </div>;
}
