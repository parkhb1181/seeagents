import { SegmentedControl, InlineError, Button } from './common';
import { useMemo, useState } from 'react';
import { api } from '../api';
import { useSettings } from '../state/app';
import { ModelCard, type ModelPick } from './ModelCard';
import { phoneMode } from '../lib/phone';
import { useT } from '../i18n';
import type { BoardProvider, ModelsResp } from '../types';
import { ProviderMark } from './ui';
import { errText } from './libraryFormat';

export function FolderField({ value, onChange, folders, label }: { value: string; onChange: (v: string) => void; folders: string[]; label: string }) {
  const { t } = useT();
  const id = useMemo(() => `folders-${Math.random().toString(36).slice(2)}`, []);
  const { meta } = useSettings();
  const [picking, setPicking] = useState(false);
  const [pickError, setPickError] = useState<string | null>(null);
  const pick = () => {
    setPicking(true);
    setPickError(null);
    api
      .pickFolder()
      .then((r) => {
        if (r.path) onChange(r.path);
      })
      .catch((e) => setPickError(errText(e)))
      .finally(() => setPicking(false));
  };
  return (
    <label className="field">
      <span>{label}</span>
      <span className="folder-row">
        {phoneMode() ? (
          <select className="input" value={value} onChange={e => onChange(e.target.value)}>
            {(value || folders.length > 0) && !folders.includes(value) && <option value={value} disabled>{value ? t('tabs.unavailableFolder', { folder: value }) : t('tabs.pickFolder')}</option>}
            {folders.length === 0 && <option value="">{t('tabs.noFolders')}</option>}
            {folders.map(folder => <option key={folder} value={folder}>{folder}</option>)}
          </select>
        ) : <input className="input" list={id} value={value} placeholder="~/project" onChange={(e) => onChange(e.target.value)} />}
        {!phoneMode() && meta?.platform === 'macos' && (
          <Button type="button" small disabled={picking} onClick={pick}>
            {t('library.browse')}
          </Button>
        )}
      </span>
      {!phoneMode() && meta && meta.platform !== 'macos' && <span className="muted small">{t('library.folderManual')}</span>}
      {pickError && <InlineError as="span">{pickError}</InlineError>}
      <datalist id={id}>
        {folders.map((f) => (
          <option key={f} value={f} />
        ))}
      </datalist>
    </label>
  );
}

export function ModelFields({
  models,
  provider,
  model,
  effort,
  fast,
  onChange,
}: {
  models: ModelsResp | null;
  provider: BoardProvider;
  model: string;
  effort: string;
  fast?: string;
  onChange: (next: Partial<ModelPick>) => void;
}) {
  const list = models?.[provider];
  if (!list) return null;
  const chosen = { model, effort, fast: fast || '' };
  return <ModelCard inline includeDefault showFast={fast !== undefined} list={list} chosen={chosen}
    current={{ ...chosen, model: model || list.default_model || '', effort: effort || list.default_effort || '' }}
    onChange={onChange} onReset={() => onChange({ model: '', effort: '', ...(fast === undefined ? {} : { fast: '' }) })} />;
}

export const agentNames: Record<BoardProvider, string> = { claude: 'Claude Code', codex: 'Codex', antigravity: 'Antigravity' };

export function ProviderField<P extends BoardProvider>({ value, onChange, options }: { value: P | null; onChange: (p: P) => void; options: readonly P[] }) {
  const { t } = useT();
  return <div className="mc-providers"><SegmentedControl group="radiogroup" label={t('library.agentLabel')} value={value} onChange={onChange}
    options={options.map(p => ({ value: p, label: <><ProviderMark provider={p} size={16} /> {agentNames[p]}</> }))} /></div>;
}
