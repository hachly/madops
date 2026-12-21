// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch } from '@mados/ui';
import { AI_FEATURES, type AiFeature } from '@mados/shared';
import { useState } from 'react';
import { ReadCache, useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { PersonName } from '../../shared/people.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { Refusal } from '../common.tsx';
import type { OwnKey } from '../types.ts';

export function AiSettingsSection() {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const settings = useToolQuery('ai.settings.get', {});
  const assistant = useToolQuery('assistant.settings.get', {});
  const switchFeature = (feature: AiFeature, on: boolean) =>
    void change({
      tool: 'ai.settings.update',
      input: { features: { [feature]: on } },
      done: () => t(on ? 'ai.settings.switchedOn' : 'ai.settings.switchedOff', { feature: t(`ai.feature.${feature}` as MessageKey) }),
      refresh: ['ai.settings.get'],
      apply: (next) => api.cache.set(ReadCache.key('ai.settings.get', {}), next),
    });
  return (
    <SettingsSection width="form" data-testid="settings-ai">
      <SectionHeader title={t('settings.section.ai')} />
      <ReadOnlyNotice />
      {settings.error && !settings.data ? <ReadError error={settings.error} onRetry={() => void settings.refresh()} /> : null}
      <SettingsCard title={t('ai.settings.features')}>
        {settings.data ? (
          <ul className="flex flex-col divide-y divide-border">
            {AI_FEATURES.map((feature) => {
              const row = settings.data?.features.find((f) => f.feature === feature);
              if (!row) return null;
              const locked = row.setBy === 'account' && !row.subAccountMayChange;
              return (
                <li key={feature} className="flex items-start gap-3 px-6 py-3" data-testid="ai-feature">
                  <Switch id={`ai-feature-${feature}`} className="mt-0.5" checked={row.on} disabled={locked} onCheckedChange={(on) => switchFeature(feature, on)} />
                  <label htmlFor={`ai-feature-${feature}`} className="min-w-0 flex-1 text-body text-text">
                    {t(`ai.feature.${feature}` as MessageKey)}
                  </label>
                </li>
              );
            })}
          </ul>
        ) : (
          <Skeleton className="m-6 h-row" />
        )}
      </SettingsCard>
      <SettingsCard title={t('ai.settings.previewOnly')}>
        <SettingsCardBody>
          {assistant.data ? (
            <>
              <SettingsToggle
                htmlFor="preview-only"
                label={t('ai.settings.previewOnlyLabel')}
                control={
                <Switch
                  id="preview-only"
                  checked={assistant.data.previewOnly}
                  onCheckedChange={(previewOnly) =>
                    void change({
                      tool: 'assistant.settings.update',
                      input: { previewOnly },
                      done: () => t(previewOnly ? 'ai.settings.previewOnlyOn' : 'ai.settings.previewOnlyOff'),
                      refresh: ['assistant.settings.get'],
                      apply: (next) => api.cache.set(ReadCache.key('assistant.settings.get', {}), next),
                    })
                  }
                  data-testid="preview-only"
                />
                }
              />
              {assistant.data.previewOnlyUsers.length > 0 ? (
                <p className="text-small text-text-secondary sm:col-span-2">
                  {t('ai.settings.previewOnlyUsers')}{' '}
                  {assistant.data.previewOnlyUsers.map((id, i) => (
                    <span key={id}>
                      {i > 0 ? ', ' : ''}
                      <PersonName userId={id} />
                    </span>
                  ))}
                </p>
              ) : null}
            </>
          ) : assistant.error ? (
            <div className="sm:col-span-2">
              <ReadError error={assistant.error} onRetry={() => void assistant.refresh()} />
            </div>
          ) : (
            <Skeleton className="h-row w-full sm:col-span-2" />
          )}
        </SettingsCardBody>
      </SettingsCard>
    </SettingsSection>
  );
}

const PROVIDERS = ['anthropic', 'openai'] as const;

export function OwnKeysSection() {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const settings = useToolQuery('ai.settings.get', {});
  const [provider, setProvider] = useState<(typeof PROVIDERS)[number]>('anthropic');
  const [key, setKey] = useState('');
  const [accepted, setAccepted] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const data = settings.data;
  const own: OwnKey | null = data?.ownKey ?? null;
  const connect = async () => {
    if (!data) return;
    setBusy(true);
    setError(null);
    const done = await change({
      tool: 'ai.own-keys.connect',
      input: { provider, apiKey: key, wordingVersion: data.ownKeyWording.version },
      done: () => t('ai.ownKey.connected'),
      refresh: ['ai.settings.get'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done.ok) {
      setKey('');
      setAccepted(false);
    }
  };
  return (
    <SettingsSection width="form" data-testid="settings-ai-own-keys">
      <SectionHeader title={t('settings.section.ai-own-keys')} />
      <ReadOnlyNotice />
      {settings.error && !data ? <ReadError error={settings.error} onRetry={() => void settings.refresh()} /> : null}
      {!data ? <Skeleton className="h-row w-full" /> : null}
      {own ? (
        <SettingsCard
          title={t('ai.ownKey.current')}
          data-testid="own-key"
          footer={
            <Button
              onClick={() =>
                void change({
                  tool: 'ai.own-keys.disconnect',
                  input: {},
                  done: () => t('ai.ownKey.switchedBack'),
                  refresh: ['ai.settings.get'],
                })
              }
              data-testid="own-key-disconnect"
            >
              {t('ai.ownKey.switchBack')}
            </Button>
          }
        >
          <div className="flex flex-col gap-4 px-6 py-5">
            {own.status === 'failing' ? <Notice tone="danger" title={t('ai.ownKey.failing')} description={t('ai.ownKey.failingHint')} /> : null}
            <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.ownKey.provider')}</dt>
                <dd className="text-body text-text">{t(`ai.ownKey.provider.${own.provider}` as MessageKey)}</dd>
              </div>
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.ownKey.key')}</dt>
                <dd>
                  <Mono>{t('ai.ownKey.last4', { last4: own.last4 })}</Mono>
                </dd>
              </div>
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.ownKey.by')}</dt>
                <dd className="text-body text-text">
                  <PersonName userId={own.connectedBy} />
                </dd>
              </div>
              <div className="flex flex-col gap-0.5">
                <dt className="text-small text-text-muted">{t('ai.ownKey.at')}</dt>
                <dd>
                  <Mono className="text-mono-meta">{format.dateTime(new Date(own.connectedAt))}</Mono>
                </dd>
              </div>
            </dl>
          </div>
        </SettingsCard>
      ) : null}
      {data ? (
        <form
          className="contents"
          onSubmit={(e) => {
            e.preventDefault();
            if (accepted && key.trim()) void connect();
          }}
        >
          <SettingsCard
            title={t(own ? 'ai.ownKey.replace' : 'ai.ownKey.connect')}
            footer={
              <Button type="submit" variant="primary" disabled={!accepted || !key.trim() || busy} data-testid="own-key-connect">
                {t('ai.ownKey.connectSubmit')}
              </Button>
            }
          >
            <SettingsCardBody>
              <Notice tone="info" className="sm:col-span-2" title={t('ai.ownKey.stayTitle')} description={t('ai.ownKey.stayHint')} />
              <div className="empty:hidden sm:col-span-2">
                <Refusal error={error} />
              </div>
              <SettingsField half label={t('ai.ownKey.provider')} htmlFor="own-key-provider">
                <Select value={provider} onValueChange={(next) => setProvider(next as typeof provider)}>
                  <SelectTrigger id="own-key-provider">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {PROVIDERS.map((p) => (
                      <SelectItem key={p} value={p}>
                        {t(`ai.ownKey.provider.${p}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </SettingsField>
              <SettingsField label={t('ai.ownKey.key')} htmlFor="own-key-value" error={error?.fieldMessage('apiKey') ?? null}>
                <Input id="own-key-value" type="password" autoComplete="off" className="font-mono text-mono" value={key} onChange={(e) => setKey(e.target.value)} />
              </SettingsField>
              <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-4 sm:col-span-2">
                <p className="text-small-medium text-text">{t('ai.ownKey.terms')}</p>
                <p className="whitespace-pre-line text-small text-text-secondary" data-testid="own-key-wording">
                  {data.ownKeyWording.text}
                </p>
                <label className="flex items-center gap-2 text-body text-text">
                  <Checkbox checked={accepted} onCheckedChange={(next) => setAccepted(next === true)} data-testid="own-key-accept" />
                  {t('ai.ownKey.accept')}
                </label>
              </div>
            </SettingsCardBody>
          </SettingsCard>
        </form>
      ) : null}
    </SettingsSection>
  );
}
