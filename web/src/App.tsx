import { Component, Suspense, lazy, useEffect, useRef, useState, type ReactNode } from 'react';
import { MOCK } from './api';
import { useT } from './i18n';
import { parseHash, type Route, type RouteName } from './lib/route';
import { Skeleton } from './components/ui';
import { PhoneGate } from './components/Phone';
import { AppProviders, useSettings } from './state/app';
import { isPhoneOrigin, phoneMode } from './lib/phone';
import { useNarrowScreen, usePhoneViewport } from './lib/phoneViewport';

// Screens not on the first paint load when opened.
const Tray = lazy(() => import('./screens/Tray').then(m => ({ default: m.Tray })));
const PhoneWorkspace = lazy(() => {
  const route = parseHash(location.hash);
  if (route.open || route.solo) void import('./components/Pane').catch(() => {});
  return import('./screens/PhoneWorkspace').then(m => ({ default: m.PhoneWorkspace }));
});
const Workspace = lazy(() => import('./screens/Workspace').then(m => ({ default: m.Workspace })));
const TemporaryChat = lazy(() => import('./components/TemporaryChat').then(m => ({ default: m.TemporaryChat })));
const Accounts = lazy(() => import('./screens/Accounts').then((m) => ({ default: m.Accounts })));
const Settings = lazy(() => import('./screens/Settings').then((m) => ({ default: m.Settings })));
const Mobile = lazy(() => import('./screens/Mobile').then((m) => ({ default: m.Mobile })));

function useRoute(): Route {
  const [route, setRoute] = useState(() => parseHash(location.hash));
  useEffect(() => {
    const onChange = () => setRoute(parseHash(location.hash));
    window.addEventListener('hashchange', onChange);
    return () => window.removeEventListener('hashchange', onChange);
  }, []);
  return route;
}

/** Last line of defence: a render error shows a message and a reload button, never a blank window. */
class ErrorBoundary extends Component<{ children: ReactNode; title: string; action: string }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="center-state" role="alert">
        <div className="state-card state-error">
          <h2>{this.props.title}</h2>
          <p>{this.state.error.message}</p>
          <button type="button" className="btn" onClick={() => location.reload()}>
            {this.props.action}
          </button>
        </div>
      </div>
    );
  }
}

function Shell() {
  const { t } = useT();
  const { settings, loaded } = useSettings();
  const route = useRoute();
  const narrow = useNarrowScreen();
  const phone = phoneMode();
  // The mock screen also supports narrow viewport QA without pairing a real phone.
  const stack = phone || (MOCK && narrow);
  usePhoneViewport(isPhoneOrigin() || stack);
  const started = useRef(false);

  // "Open on" preference: only applies to a plain launch, never to a deep link.
  useEffect(() => {
    if (!loaded || started.current) return;
    started.current = true;
    if (!phone && settings.defaultView === 'accounts' && (location.hash === '' || location.hash === '#/')) {
      location.hash = '#/accounts';
    }
  }, [loaded, settings.defaultView, phone]);

  useEffect(() => {
    document.body.classList.toggle('is-tray', route.name === 'tray');
    if (route.name !== 'tray' && route.name !== 'temporary' && !route.solo) window.name = 'seeagents-main';
    const titles: Record<RouteName, string> = {
      workspace: 'SeeAgents',
      temporary: t('temporary.title') + ' · SeeAgents',
      accounts: `${t('acct.title')} · SeeAgents`,
      settings: `${t('nav.settings')} · SeeAgents`,
      tray: 'SeeAgents',
      mobile: `${t('mobile.title')} · SeeAgents`,
    };
    document.title = titles[route.name];
  }, [route.name, route.solo, t]);

  return (
    <ErrorBoundary title={t('state.crashTitle')} action={t('state.reload')}>
      <a href="#main" className="skip-link" onClick={(e) => {
        e.preventDefault();
        const main = document.getElementById('main');
        if (main?.inert) {
          document.querySelector<HTMLButtonElement>('.sidebar-head button, .sidebar .search input')?.focus();
          return;
        }
        if (main) {
          main.tabIndex = -1;
          main.focus();
        }
      }}>
        {t('common.skip')}
      </a>
      {MOCK && route.name !== 'tray' && <div className="mock-flag">{t('state.mock')}</div>}
      <PhoneGate>
        <Suspense
          fallback={
            <div className="center-state">
              <Skeleton lines={6} />
            </div>
          }
        >
          {stack && route.name === 'accounts' && <Accounts />}
          {route.name === 'temporary' && (isPhoneOrigin() ? <PhoneWorkspace openParam={null} solo={null} />
            : loaded ? <TemporaryChat /> : <Skeleton lines={3} />)}
          {route.name === 'settings' && <Settings />}
          {route.name === 'tray' && <Tray />}
          {stack && route.name === 'mobile' && <Mobile />}
          {stack && route.name === 'workspace' && <PhoneWorkspace openParam={route.open} solo={route.solo} />}
          {!stack && (route.name === 'workspace' || route.name === 'accounts' || route.name === 'mobile') &&
            <Workspace key={route.solo ?? 'main'} openParam={route.open} solo={route.solo} accountsOpen={route.name === 'accounts'} mobileOpen={route.name === 'mobile'} />}
        </Suspense>
      </PhoneGate>
    </ErrorBoundary>
  );
}

export default function App() {
  return (
    <AppProviders>
      <Shell />
    </AppProviders>
  );
}
