// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, EmptyState, Notice, PageHeader, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Timer } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { channelText } from '../conversations/types.ts';
import { waited } from '../conversations/inbox-list.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { PersonName } from '../shared/people.tsx';
import type { MessageKey } from '../i18n/translator.ts';

const PERIODS = [7, 30, 90] as const;
type Period = (typeof PERIODS)[number];

const duration = (seconds: number | null): string => (seconds === null ? '—' : seconds < 60 ? `${String(Math.round(seconds))}s` : waited(seconds * 1000));

function Analytics({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const [period, setPeriod] = useState<Period>(7);
  const now = useMemo(() => Date.now(), []);
  const report = useToolQuery('conversations.response-report', { from: new Date(now - period * 86_400_000).toISOString(), to: new Date(now).toISOString() });
  const r = report.data;
  const percent = (n: number, of: number) => (of === 0 ? '—' : `${String(Math.round((n / of) * 100))}%`);
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-4 p-4 md:p-6" data-testid="inbox-analytics">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 className="sr-only">{t('messaging.analytics.title')}</h2>
        </div>
        <div role="group" aria-label={t('messaging.analytics.period')} className="flex gap-0.5 rounded-md bg-chip p-0.5">
          {PERIODS.map((p) => (
            <Button key={p} size="sm" variant="ghost" aria-pressed={period === p} className={cn('h-control-sm px-2.5', period === p && 'bg-surface text-text shadow-xs hover:bg-surface')} onClick={() => setPeriod(p)} data-testid={`analytics-period-${String(p)}`}>
              {t('messaging.analytics.days', { count: p })}
            </Button>
          ))}
        </div>
      </div>
      {report.error ? <Notice tone="danger" title={t('messaging.analytics.error')} description={report.error.message} /> : null}
      {r && r.targetMinutes === null ? (
        <Notice
          title={t('messaging.analytics.noTarget')}
          action={
            <Button size="sm" asChild>
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'ticket-sla' }}>
                {t('messaging.analytics.setTarget')}
              </Link>
            </Button>
          }
          data-testid="analytics-no-target"
        />
      ) : null}
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
        <Stat label={t('messaging.analytics.median')} value={r ? duration(r.medianSeconds) : ''} loading={!r} />
        <Stat label={t('messaging.analytics.average')} value={r ? duration(r.averageSeconds) : ''} loading={!r} />
        <Stat label={t('messaging.analytics.within')} value={r ? (r.targetMinutes === null ? '—' : percent(r.withinTarget, r.waits)) : ''} {...(r?.targetMinutes ? { hint: t('messaging.analytics.target', { time: waited(r.targetMinutes * 60_000) }) } : {})} loading={!r} />
        <Stat label={t('messaging.analytics.breached')} value={r ? format.number(r.breached) : ''} loading={!r} />
        <Stat label={t('messaging.analytics.waiting')} value={r ? format.number(r.stillWaiting) : ''} {...(r ? { hint: t('messaging.analytics.ofWaits', { count: format.number(r.waits) }) } : {})} loading={!r} />
      </div>
      {!r ? (
        <Skeleton className="h-40 w-full" />
      ) : r.waits === 0 ? (
        <EmptyState icon={Timer} title={t('messaging.analytics.empty')} data-testid="analytics-empty" />
      ) : (
        <div className="grid gap-4 lg:grid-cols-2">
          <Card className="overflow-hidden p-0">
            <Table aria-label={t('messaging.analytics.byResponder')} data-testid="analytics-responders">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('messaging.analytics.byResponder')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.answered')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.median')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {r.byResponder.map((row) => (
                  <TableRow key={`${row.authorKind}:${row.authorId}`}>
                    <TableCell>{row.authorKind === 'user' ? <PersonName userId={row.authorId} /> : t(`messaging.analytics.author.${row.authorKind === 'live-ai-agent' || row.authorKind === 'workflow-ai-step' ? 'ai' : row.authorKind === 'workflow' || row.authorKind === 'system' ? 'automation' : 'other'}` as MessageKey)}</TableCell>
                    <TableCell className="text-end font-mono">{format.number(row.answered)}</TableCell>
                    <TableCell className="text-end font-mono">{duration(row.medianSeconds)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
          <Card className="overflow-hidden p-0">
            <Table aria-label={t('messaging.analytics.byChannel')} data-testid="analytics-channels">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('messaging.analytics.byChannel')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.waits')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.median')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.breached')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {r.byChannel.map((row) => (
                  <TableRow key={row.channel}>
                    <TableCell>{t(channelText(row.channel))}</TableCell>
                    <TableCell className="text-end font-mono">{format.number(row.waits)}</TableCell>
                    <TableCell className="text-end font-mono">{duration(row.medianSeconds)}</TableCell>
                    <TableCell className="text-end font-mono">{format.number(row.breached)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
          <Card className="overflow-hidden p-0 lg:col-span-2">
            <Table aria-label={t('messaging.analytics.byDay')} data-testid="analytics-days">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('messaging.analytics.byDay')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.waits')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.answered')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.median')}</TableHead>
                  <TableHead className="text-end">{t('messaging.analytics.breached')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {r.byDay.map((row) => (
                  <TableRow key={row.day}>
                    <TableCell className="font-mono">{format.calendarDate(new Date(`${row.day}T12:00:00Z`))}</TableCell>
                    <TableCell className="text-end font-mono">{format.number(row.waits)}</TableCell>
                    <TableCell className="text-end font-mono">{format.number(row.answered)}</TableCell>
                    <TableCell className="text-end font-mono">{duration(row.medianSeconds)}</TableCell>
                    <TableCell className="text-end font-mono">{format.number(row.breached)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
        </div>
      )}
    </div>
  );
}

export function ConversationReport() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="reporting" />;
  return (
    <div className="flex min-h-full flex-col" data-testid="conversation-report">
      <PageHeader title={t('money.command.conversationReport')} />
      <Analytics key={subAccountId} subAccountId={subAccountId} />
    </div>
  );
}
