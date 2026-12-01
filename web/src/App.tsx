import { Component, useEffect, useRef, useState, type ReactNode } from 'react';
import { MOCK } from './api';
import { useT } from './i18n';
import { parseHash, type Route, type RouteName } from './lib/route';
import { Accounts } from './screens/Accounts';
import { Settings } from './screens/Settings';
import { Mobile } from './screens/Mobile';
import { Tray } from './screens/Tray';
import { Workspace } from './screens/Workspace';
import { PhoneGate } from './components/Phone';
import { AppProviders, useSettings } from './state/app';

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
  const started = useRef(false);

  // "Open on" preference: only applies to a plain launch, never to a deep link.
  useEffect(() => {
    if (!loaded || started.current) return;
    started.current = true;
    if (settings.defaultView === 'accounts' && (location.hash === '' || location.hash === '#/')) {
      location.hash = '#/accounts';
    }
  }, [loaded, settings.defaultView]);

  useEffect(() => {
    document.body.classList.toggle('is-tray', route.name === 'tray');
    if (route.name !== 'tray' && !route.solo) window.name = 'seeagents-main';
    const titles: Record<RouteName, string> = {
      workspace: 'SeeAgents',
      accounts: `${t('acct.title')} · SeeAgents`,
      settings: `${t('nav.settings')} · SeeAgents`,
      tray: 'SeeAgents',
      mobile: `${t('mobile.title')} · SeeAgents`,
    };
    document.title = titles[route.name];
  }, [route.name, t]);

  return (
    <ErrorBoundary title={t('state.crashTitle')} action={t('state.reload')}>
      <a href="#main" className="skip-link" onClick={(e) => {
        e.preventDefault();
        const main = document.getElementById('main');
        if (main) {
          main.tabIndex = -1;
          main.focus();
        }
      }}>
        {t('common.skip')}
      </a>
      {MOCK && route.name !== 'tray' && <div className="mock-flag">{t('state.mock')}</div>}
      <PhoneGate>
      {route.name === 'accounts' && <Accounts />}
      {route.name === 'settings' && <Settings />}
      {route.name === 'tray' && <Tray />}
      {route.name === 'mobile' && <Mobile />}
      {route.name === 'workspace' && <Workspace key={route.solo ?? 'main'} openParam={route.open} solo={route.solo} />}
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
