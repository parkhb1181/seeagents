import { useT } from '../i18n';
import { useSettings } from '../state/app';
import { emptyModelChoice, newSessionDefaults } from '../lib/newSessionDefaults';
import type { ProviderKind, ProviderModels } from '../types';
import { ModelCard, type ModelPick } from './ModelCard';
import { useModelCatalog } from './useModelCatalog';

import { agentNames, ProviderField } from './SessionFields';
import { SegmentedControl } from './common';

const providers = ['codex', 'claude', 'antigravity'] as const;

function splitModel(value: string) {
  const slash = value.indexOf('/');
  return slash < 0 ? { provider: value, model: '' } : { provider: value.slice(0, slash), model: value.slice(slash + 1) };
}

function isProvider(value: string): value is ProviderKind {
  return Object.hasOwn(agentNames, value);
}

function PreferenceCard({ list, chosen, onChange, onReset, canReset }: {
  list?: ProviderModels; chosen: ModelPick; onChange: (change: Partial<ModelPick>) => void;
  onReset: () => void; canReset?: boolean;
}) {
  if (!list) return null;
  return <ModelCard inline includeDefault list={list} chosen={chosen} canReset={canReset}
    current={{ ...chosen, model: chosen.model || list.default_model || '', effort: chosen.effort || list.default_effort || '' }}
    onChange={onChange} onReset={onReset} />;
}

export function NewSessionModelPicker({ showLabel = true }: { showLabel?: boolean }) {
  const { settings, patch } = useSettings();
  const { t } = useT();
  const catalog = useModelCatalog('shared');
  const { provider, choice } = newSessionDefaults(settings);
  const save = (provider: ProviderKind, choice: ModelPick) => patch({ newSessionDefault: { provider, ...choice } });
  return <div className="delegate-model-picker">
    {showLabel && <span className="mc-caption">{t('agents.newSessionModel')}</span>}
    <ProviderField value={provider} options={providers} onChange={id => save(id, emptyModelChoice)} />
    <PreferenceCard key={provider} list={catalog?.[provider]} chosen={choice}
      onChange={change => save(provider, { ...choice, ...change })}
      onReset={() => save(provider, emptyModelChoice)} />
  </div>;
}

export function DelegateModelPicker({ session, showLabel = true }: { session?: string; showLabel?: boolean }) {
  const { settings, patch } = useSettings();
  const { t } = useT();
  const catalog = useModelCatalog('shared');
  const override = session ? settings.sessionMeta?.[session] : undefined;
  const global = splitModel(settings.delegateModel || 'auto');
  const prefs = override?.delegateModel ? override : settings;
  const { provider, model } = splitModel(prefs.delegateModel || 'auto');
  const list = isProvider(provider) ? catalog?.[provider] : undefined;
  const selectedProvider = session && !override?.delegateModel ? '' : provider;
  const chosen = { model, effort: prefs.delegateEffort || '', fast: prefs.delegateFast || '' };
  const globalList = isProvider(global.provider) ? catalog?.[global.provider] : undefined;
  const globalModel = global.model || globalList?.default_model;
  const globalLabel = isProvider(global.provider)
    ? [agentNames[global.provider], globalList?.models.find(m => m.id === globalModel)?.label || globalModel || t('composer.runtimeModel')].filter(Boolean).join(' · ')
    : t('agents.automatic');
  const save = (provider: string, pick?: ModelPick) => {
    const value = {
      delegateModel: pick?.model ? provider + '/' + pick.model : provider,
      delegateEffort: pick?.effort || '',
      delegateFast: pick?.fast || '',
    };
    patch(session ? { sessionMeta: { [session]: value } } : value);
  };
  return <div className="delegate-model-picker">
    {showLabel && <span className="mc-caption">{t('agents.delegateModel')}</span>}
    <div className="mc-policy"><SegmentedControl group="radiogroup" label={t('agents.delegateModel')} value={selectedProvider}
      options={[...(session ? [{ value: '', label: t('agents.inheritModel', { model: globalLabel }) }] : []),
        { value: 'auto', label: t('agents.automatic') }]} onChange={id => save(id)} /></div>
    <ProviderField value={isProvider(selectedProvider) ? selectedProvider : null} options={providers} onChange={id => save(id)} />
    <PreferenceCard key={provider} list={list} chosen={chosen} canReset={Boolean(selectedProvider)}
      onChange={change => save(provider, { ...chosen, ...change })}
      onReset={() => save(session ? '' : 'auto')} />
    <label className="agent-model-choice">
      <span>{t('agents.agentLimit')}</span>
      <select className="input" value={(session ? override?.agentLimit : settings.agentLimit) ?? ''} onChange={e => {
        const value = { agentLimit: e.target.value ? Number(e.target.value) : null };
        patch(session ? { sessionMeta: { [session]: value } } : value);
      }}>
        <option value="">{session ? t('agents.inheritModel', { model: settings.agentLimit?.toString() || t('agents.automatic') }) : t('agents.automatic')}</option>
        {Array.from({ length: 32 }, (_, i) => i + 1).map(n => <option key={n} value={n}>{n}</option>)}
      </select>
    </label>
  </div>;
}
