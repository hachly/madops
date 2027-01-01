// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Card, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { addDays, isLocalDate, startOfDay } from '@mados/shared/local-time';
import { ArrowRight, Search } from 'lucide-react';
import { useEffect, useState } from 'react';
import { today } from '../../i18n/format.ts';
import { ZoneNote } from '../../shared/date-input.tsx';
import { useApi } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { errorOf } from '../../money/common.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { useWholeList } from '../../shared/pages.tsx';

const ALL = 'all';
const FIGURES = ['opens', 'chats', 'withDetails', 'replied', 'byPerson', 'byAgent', 'ratedUp', 'ratedDown'] as const;
type Figures = Record<(typeof FIGURES)[number] | 'medianFirstReplySeconds', number>;
const NONE: Figures = { opens: 0, chats: 0, withDetails: 0, replied: 0, byPerson: 0, byAgent: 0, ratedUp: 0, ratedDown: 0, medianFirstReplySeconds: 0 };

export function ChatInsights() {
  const { t, format } = useApp();
  const api = useApi();
  const widgets = useWholeList('sites.chat-widgets.list', 'widgets', {});
  const [picked, setPicked] = useState(ALL);
  const { zone } = useBusinessZone();
  const [from, setFrom] = useState(() => addDays(today(zone), -6));
  const [to, setTo] = useState(() => today(zone));
  const [rows, setRows] = useState<{ id: string; name: string; values: Figures }[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const listed = widgets.data?.widgets ?? [];
  const chosen = picked === ALL ? listed : listed.filter((w) => w.id === picked);
  const ids = chosen.map((w) => w.id).join(',');

  useEffect(() => {
    if (!widgets.data) return;
    let live = true;
    const start = new Date(startOfDay(from, zone)).toISOString();
    const end = new Date(startOfDay(addDays(to, 1), zone)).toISOString();
    setRows(null);
    setProblem(null);
    void Promise.all(
      chosen.map(async (w) => {
        const read = await api.call('sites.analytics.query', { widgetId: w.id, from: start, to: end });
        return { id: w.id, name: w.name, values: { ...NONE, ...read.totals } };
      }),
    ).then(
      (got) => (live ? setRows(got) : undefined),
      (caught: unknown) => (live ? setProblem(errorOf(caught).message) : undefined),
    );
    return () => {
      live = false;
    };
  }, [api, ids, from, to, zone, widgets.data]);

  const total: Figures = { ...NONE };
  for (const row of rows ?? []) for (const name of FIGURES) total[name] += row.values[name];
  const answered = (rows ?? []).filter((r) => r.values.replied > 0);
  total.medianFirstReplySeconds = answered.length === 0 ? 0 : Math.round(answered.reduce((sum, r) => sum + r.values.medianFirstReplySeconds * r.values.replied, 0) / Math.max(1, total.replied));
  const rated = total.ratedUp + total.ratedDown;
  const empty = rows !== null && FIGURES.every((name) => total[name] === 0);

  return (
    <div className="flex flex-col gap-4" data-testid="chat-insights">
      <Card className="flex flex-wrap items-center gap-3 p-3">
        <div className="flex flex-wrap items-center gap-2">
          <Select value={picked} onValueChange={setPicked}>
            <SelectTrigger className="w-48" aria-label={t('sites.chat.insights.widget')} data-testid="chat-insights-widget">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('sites.chat.insights.all')}</SelectItem>
              {listed.map((w) => (
                <SelectItem key={w.id} value={w.id}>
                  {w.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Input type="date" className="w-40 font-mono text-mono" value={from} max={to} aria-label={t('sites.chat.insights.from')} onChange={(e) => (isLocalDate(e.target.value) ? setFrom(e.target.value) : undefined)} data-testid="chat-insights-from" />
          <Icon icon={ArrowRight} size="sm" className="text-text-muted" />
          <Input type="date" className="w-40 font-mono text-mono" value={to} min={from} aria-label={t('sites.chat.insights.to')} onChange={(e) => (isLocalDate(e.target.value) ? setTo(e.target.value) : undefined)} data-testid="chat-insights-to" />
          <ZoneNote zone={zone} />
        </div>
      </Card>
      {problem ? <Notice tone="danger" title={t('sites.list.readError')} description={problem} /> : null}
      {rows === null && !problem ? <Skeleton className="h-24 w-full" /> : null}
      {empty ? (
        <div className="flex flex-col items-center gap-2 py-16 text-center" data-testid="chat-insights-empty">
          <span className="flex size-10 items-center justify-center rounded-full bg-accent-soft text-accent">
            <Search className="size-icon-md" aria-hidden="true" />
          </span>
          <p className="text-body-medium text-text">{t('sites.chat.insights.empty')}</p>
        </div>
      ) : null}
      {rows !== null && !empty ? (
        <>
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-6">
            <Stat label={t('sites.chat.insights.opens')} value={format.number(total.opens)} />
            <Stat label={t('sites.chat.insights.chats')} value={format.number(total.chats)} />
            <Stat label={t('sites.chat.insights.leads')} value={format.number(total.withDetails)} />
            <Stat label={t('sites.chat.insights.answered')} value={format.number(total.replied)} />
            <Stat label={t('sites.chat.insights.firstReply')} value={total.replied === 0 ? '—' : t('sites.chat.insights.minutes', { count: format.number(Math.max(1, Math.round(total.medianFirstReplySeconds / 60))) })} />
            <Stat label={t('sites.chat.insights.satisfaction')} value={rated === 0 ? '—' : `${format.number(Math.round((total.ratedUp / rated) * 100))}%`} />
          </div>
          <Card className="overflow-x-auto">
            <Table aria-label={t('sites.chat.insights.perWidget')}>
              <TableHeader>
                <tr>
                  <TableHead>{t('sites.list.name')}</TableHead>
                  <TableHead>{t('sites.chat.insights.opens')}</TableHead>
                  <TableHead>{t('sites.chat.insights.chats')}</TableHead>
                  <TableHead>{t('sites.chat.insights.leads')}</TableHead>
                  <TableHead>{t('sites.chat.insights.answered')}</TableHead>
                  <TableHead className="hidden md:table-cell">{t('sites.chat.insights.byAgent')}</TableHead>
                </tr>
              </TableHeader>
              <TableBody>
                {rows.map((row) => (
                  <TableRow key={row.id}>
                    <TableCell>{row.name}</TableCell>
                    <TableCell className="font-mono text-mono">{format.number(row.values.opens)}</TableCell>
                    <TableCell className="font-mono text-mono">{format.number(row.values.chats)}</TableCell>
                    <TableCell className="font-mono text-mono">{format.number(row.values.withDetails)}</TableCell>
                    <TableCell className="font-mono text-mono">{format.number(row.values.replied)}</TableCell>
                    <TableCell className="hidden font-mono text-mono md:table-cell">{format.number(row.values.byAgent)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
        </>
      ) : null}
    </div>
  );
}
