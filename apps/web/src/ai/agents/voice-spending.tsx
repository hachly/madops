// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Mono, Skeleton } from '@mados/ui';
import { useState } from 'react';
import { ReadCache, useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct, useMoney } from '../../money/common.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { Field, Refusal } from '../common.tsx';
import type { LiveAgent } from '../types.ts';
import { SectionCard } from './section.tsx';

export function SpendingSection({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const money = useMoney();
  const limits = useToolQuery('live-ai-agents.limits.get', { agentId: agent.id });
  const [cap, setCap] = useState<number | null | undefined>(undefined);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const data = limits.data;
  const capText = data?.dailyCap ? money(data.dailyCap) : t('ai.agent.spending.noCap');
  const description = t('ai.agent.spending.description');
  const summary = data?.dailyCap ? `${t('ai.agent.spending.cap')} ${capText}` : capText;
  const saved = data?.dailyCap?.amountMicros ?? null;
  const shown = cap === undefined ? saved : cap;
  const currency = data?.dailyCap?.currency ?? data?.spentToday?.currency ?? 'USD';
  const save = async (amount: number | null) => {
    setBusy(true);
    setError(null);
    const answer = await act({
      tool: 'live-ai-agents.limits.set',
      input: { agentId: agent.id, dailyCap: amount === null ? null : { amountMicros: amount, currency } },
      done: () => t('ai.agent.spending.saved'),
      refresh: ['live-ai-agents.limits.get'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (answer) {
      api.cache.set(ReadCache.key('live-ai-agents.limits.get', { agentId: agent.id }), answer);
      setCap(undefined);
    }
    setBusy(false);
  };
  return (
    <SectionCard id="spending" title={t('ai.agent.section.spending')} summary={data ? summary : description}>
      <Refusal error={error ?? (limits.error && !data ? limits.error : null)} />
      {data ? (
        <>
          <p className="text-body text-text-secondary">{description}</p>
          <dl className="grid grid-cols-2 gap-3 sm:grid-cols-3">
            <div className="flex flex-col gap-0.5">
              <dt className="text-small text-text-muted">{t('ai.agent.spending.today')}</dt>
              <dd className="flex items-center gap-1.5">
                <Mono className="text-mono-money" data-testid="spent-today">
                  {data.spentToday ? money(data.spentToday) : null}
                </Mono>
                {data.capped ? <Badge tone="danger">{t('ai.agent.spending.capped')}</Badge> : null}
              </dd>
            </div>
            <div className="flex flex-col gap-0.5">
              <dt className="text-small text-text-muted">{t('ai.agent.spending.cap')}</dt>
              <dd>
                <Mono className="text-mono-money" data-testid="daily-cap">
                  {capText}
                </Mono>
              </dd>
            </div>
            <div className="flex flex-col gap-0.5">
              <dt className="text-small text-text-muted">{t('ai.agent.spending.resets')}</dt>
              <dd>
                <Mono className="text-mono-meta">{format.zonedTime(new Date(data.resetsAt))}</Mono>
              </dd>
            </div>
          </dl>
          <Field label={t('ai.agent.spending.setCap')} htmlFor="daily-cap" hint={t('ai.agent.spending.capHint')} error={error?.fieldMessage('dailyCap') ?? null}>
            <div className="flex flex-wrap items-center gap-2">
              <MoneyInput id="daily-cap" className="w-40" value={shown} currency={currency} onChange={(next) => setCap(next)} />
              <Button size="sm" variant="primary" disabled={busy || shown === saved || shown === null} onClick={() => shown !== null && void save(shown)} data-testid="save-cap">
                {t('ai.save')}
              </Button>
              {saved !== null ? (
                <Button size="sm" variant="ghost" disabled={busy} onClick={() => void save(null)}>
                  {t('ai.agent.spending.removeCap')}
                </Button>
              ) : null}
            </div>
          </Field>
        </>
      ) : limits.loading ? (
        <Skeleton className="h-row w-full" />
      ) : null}
    </SectionCard>
  );
}
