// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Notice } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ReadError, useSettingsChange } from './access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField } from './section.tsx';

const KEYS = ['slipsHigh', 'daysHigh', 'slipsMedium', 'daysMedium'] as const;
type Key = (typeof KEYS)[number];
type Thresholds = Record<Key, number>;

const textOf = (t: Thresholds): Record<Key, string> => ({ slipsHigh: String(t.slipsHigh), daysHigh: String(t.daysHigh), slipsMedium: String(t.slipsMedium), daysMedium: String(t.daysMedium) });

export function DealRisk({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const query = useToolQuery('opportunities.settings.get', {});
  const saved = query.data?.atRisk;
  const [draft, setDraft] = useState<Record<Key, string> | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (saved) setDraft(textOf(saved));
  }, [saved?.slipsHigh, saved?.daysHigh, saved?.slipsMedium, saved?.daysMedium]);

  const changed = draft !== null && saved !== undefined && KEYS.some((k) => draft[k] !== String(saved[k]));
  const save = async () => {
    if (!draft) return;
    setBusy(true);
    setError(null);
    const atRisk = Object.fromEntries(KEYS.map((k) => [k, /^\d+$/.test(draft[k].trim()) ? Number(draft[k].trim()) : draft[k]])) as unknown as Thresholds;
    await change({
      tool: 'opportunities.settings.update',
      input: { atRisk },
      manage: true,
      done: () => t('settings.dealRisk.saved'),
      refresh: ['opportunities.settings.get', 'opportunities.forecast'],
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
  };

  const field = (key: Key, tier: 'high' | 'medium', what: 'slips' | 'days') => (
    <SettingsField half label={`${t(`settings.dealRisk.${tier}`)} · ${t(`settings.dealRisk.${what}`)}`} htmlFor={`deal-risk-${key}`} error={error?.fieldMessage(`atRisk.${key}`) ?? null}>
      <Input
        id={`deal-risk-${key}`}
        inputMode="numeric"
        disabled={readOnly || draft === null}
        value={draft?.[key] ?? ''}
        onChange={(e) => setDraft((d) => (d ? { ...d, [key]: e.target.value.replace(/[^0-9]/g, '').slice(0, 4) } : d))}
        data-testid={`deal-risk-${key}`}
      />
    </SettingsField>
  );

  return (
    <SettingsCard
      title={t('settings.dealRisk.title')}
      className="max-w-200"
      data-testid="deal-risk"
      aside={
        <Button variant="primary" size="sm" disabled={readOnly || !changed || busy} onClick={() => void save()} data-testid="deal-risk-save">
          {t('crm.save')}
        </Button>
      }
    >
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {error?.beyond('atRisk.slipsHigh', 'atRisk.daysHigh', 'atRisk.slipsMedium', 'atRisk.daysMedium') ? (
        <Notice tone="danger" title={t('settings.refusedTitle')} description={error.beyond('atRisk.slipsHigh', 'atRisk.daysHigh', 'atRisk.slipsMedium', 'atRisk.daysMedium')} />
      ) : null}
      <SettingsCardBody>
        {field('slipsHigh', 'high', 'slips')}
        {field('daysHigh', 'high', 'days')}
        {field('slipsMedium', 'medium', 'slips')}
        {field('daysMedium', 'medium', 'days')}
      </SettingsCardBody>
    </SettingsCard>
  );
}
