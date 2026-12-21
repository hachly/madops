// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { AI_FEATURES } from '@mados/shared';
import { Link, useParams } from '@tanstack/react-router';
import { BarChart3 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadState, todayIn } from '../../money/common.tsx';
import { SectionHeader } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { Field } from '../common.tsx';

const FEATURES = [...AI_FEATURES, 'media'] as const;

export function AiUsageSection() {
  const { t, format, prefs } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const [from, setFrom] = useState(todayIn(prefs.timeZone, -29));
  const [to, setTo] = useState(todayIn(prefs.timeZone));
  const [feature, setFeature] = useState<(typeof FEATURES)[number] | 'all'>('all');
  const [limit, setLimit] = useState(100);
  const usage = useToolQuery('ai.usage.list', { limit, ...(from ? { from } : {}), ...(to ? { to } : {}), ...(feature === 'all' ? {} : { feature }) });
  const totals = new Map<string, number>();
  for (const line of usage.data?.lines ?? []) if (line.cost) totals.set(line.cost.currency, addMicros(totals.get(line.cost.currency) ?? 0, line.cost.amountMicros));
  return (
    <SettingsSection data-testid="settings-ai-usage">
      <SectionHeader title={t('settings.section.ai-usage')} />
      <SettingsList
        toolbar={
      <div className="flex w-full flex-wrap items-end gap-3">
        <Field label={t('ai.usage.from')} htmlFor="usage-from">
          <Input id="usage-from" type="date" className="w-40 font-mono text-mono" value={from} onChange={(e) => setFrom(e.target.value)} />
        </Field>
        <Field label={t('ai.usage.to')} htmlFor="usage-to">
          <Input id="usage-to" type="date" className="w-40 font-mono text-mono" value={to} onChange={(e) => setTo(e.target.value)} />
        </Field>
        <Field label={t('ai.usage.feature')} htmlFor="usage-feature">
          <Select value={feature} onValueChange={(next) => setFeature(FEATURES.find((f) => f === next) ?? 'all')}>
            <SelectTrigger id="usage-feature" className="w-56">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">{t('ai.usage.allFeatures')}</SelectItem>
              {FEATURES.map((f) => (
                <SelectItem key={f} value={f}>
                  {t(`ai.feature.${f}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <div className="flex flex-col gap-0.5 sm:ms-auto">
          <span className="text-small text-text-muted">{t('ai.usage.total')}</span>
          <Mono className="text-mono-money" data-testid="usage-total">
            {totals.size ? [...totals].map(([currency, micros]) => format.micros(micros, currency)).join(' + ') : format.number(0)}
          </Mono>
        </div>
      </div>
        }
        footer={
          usage.data?.cursor ? (
            limit < 200 ? (
              <Button size="sm" onClick={() => setLimit(200)}>
                {t('ai.usage.more')}
              </Button>
            ) : (
              <p className="text-small text-text-muted">{t('ai.usage.narrow')}</p>
            )
          ) : null
        }
      >
      <ReadState query={usage} empty={(d) => d.lines.length === 0} icon={BarChart3} emptyTitle={t('ai.usage.empty')} testId="ai-usage">
        {(data) => (
              <Table aria-label={t('settings.section.ai-usage')}>
                <TableHeader>
                  <tr>
                    <TableHead>{t('ai.usage.day')}</TableHead>
                    <TableHead>{t('ai.usage.feature')}</TableHead>
                    <TableHead>{t('ai.usage.agent')}</TableHead>
                    <TableHead className="text-end">{t('ai.usage.tokens')}</TableHead>
                    <TableHead className="text-end">{t('ai.usage.minutes')}</TableHead>
                    <TableHead className="text-end">{t('ai.usage.searches')}</TableHead>
                    <TableHead className="text-end">{t('ai.usage.cost')}</TableHead>
                  </tr>
                </TableHeader>
                <TableBody>
                  {data.lines.map((line, i) => (
                    <TableRow key={`${line.day}-${line.feature}-${line.agent?.id ?? ''}-${i}`} data-testid="usage-line">
                      <TableCell>
                        <Mono className="text-mono-meta">{format.date(new Date(`${line.day}T12:00:00`))}</Mono>
                      </TableCell>
                      <TableCell>{t(`ai.feature.${line.feature}` as MessageKey)}</TableCell>
                      <TableCell>
                        {line.agent && subAccountId ? (
                          line.agent.kind === 'live-ai-agent' ? (
                            <Link to="/s/$subAccountId/ai-agents/agents/$agentId" params={{ subAccountId, agentId: line.agent.id }} className="text-text hover:underline">
                              {line.agent.name}
                            </Link>
                          ) : (
                            <Link to="/s/$subAccountId/ai-agents/routines/$routineId" params={{ subAccountId, routineId: line.agent.id }} className="text-text hover:underline">
                              {line.agent.name}
                            </Link>
                          )
                        ) : (
                          <span className="text-text-muted">—</span>
                        )}
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{format.number(line.inputTokens + line.outputTokens)}</Mono>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{line.minutes ? format.number(line.minutes) : '—'}</Mono>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{line.searches ? format.number(line.searches) : '—'}</Mono>
                      </TableCell>
                      <TableCell className="text-end">{line.ownKey ? <Badge>{t('ai.usage.ownKey')}</Badge> : <Mono>{line.cost ? format.micros(line.cost.amountMicros, line.cost.currency) : '—'}</Mono>}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
        )}
      </ReadState>
      </SettingsList>
    </SettingsSection>
  );
}
