import { useEffect, useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import type { Extension } from '../types';
import { ProviderMark, ListState } from './ui';
import { errText } from './libraryFormat';
import { FileActions } from './FileActions';

export function PluginsView() {
  const { t } = useT();
  const [list, setList] = useState<Extension[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.getExtensions().then(setList, (e) => setError(errText(e)));
  }, []);
  if (error || !list?.length) return (
    <ListState error={error} loading={!list} title={t('library.noPlugins')} body={t('library.noPluginsBody')} />
  );
  const agents: Extension['agent'][] = ['claude', 'codex', 'antigravity'];
  const names = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };
  return (
    <>
      <p className="muted small">{t('library.pluginsHint')}</p>
      {agents.map((agent) => {
        const rows = list.filter((e) => e.agent === agent);
        if (rows.length === 0) return null;
        return (
          <section key={agent} className="library-group">
            <h2>
              <ProviderMark provider={agent} /> {names[agent]} <span className="count">{rows.length}</span>
            </h2>
            <ul className="library-list">
              {rows.map((e) => (
                <li key={`${e.kind}:${e.name}`} className="library-item">
                  <span className="library-row-top">
                    <span className="library-title">{e.name}</span>
                    <span className="tag">{t(`library.kind.${e.kind}` as const)}</span>
                    {e.ours && <span className="tag tag-ours">SeeAgents</span>}
                    {e.kind === 'plugin' && <span className={`tag${e.enabled ? ' tag-on' : ''}`}>{e.enabled ? t('library.on') : t('library.off')}</span>}
                    <span className="grow" />
                    <FileActions path={e.path} exists />
                  </span>
                  {e.description && <span className="muted small">{e.description}</span>}
                </li>
              ))}
            </ul>
          </section>
        );
      })}
    </>
  );
}
