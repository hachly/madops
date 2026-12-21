// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Card, Icon, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Clock } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useZone } from './common.tsx';
import { PeriodPicker, SeriesColumns, changeOf, periodInput, useFigureText, useMetrics, type PeriodChoice } from './figures.tsx';

const HEADLINE = ['social.posts', 'social.impressions', 'social.reach', 'social.engagement', 'social.likes', 'social.comments', 'social.shares', 'social.clicks'] as const;
const ENGAGEMENT = ['social.engagement'] as const;
const PER_POST = ['social.likes', 'social.comments', 'social.shares'] as const;
const POSTS = ['social.posts'] as const;
const ALL = 'all';

export function SocialStatistics() {
  const { t, format } = useApp();
  const zone = useZone();
  const text = useFigureText();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const [period, setPeriod] = useState<PeriodChoice>({ preset: 'last-30-days' });
  const [accountId, setAccountId] = useState<string>(ALL);
  const accounts = useToolQuery('social-accounts.list', {});
  const base = periodInput(period, zone);
  const filter = accountId === ALL ? {} : { filter: { field: 'accountId', op: 'is', value: accountId } };
  const headline = useMetrics(HEADLINE, base ? { period: base, compare: 'previous-period', ...filter } : null);
  const [days] = useMetrics(ENGAGEMENT, base ? { period: base, interval: 'day', ...filter } : null);
  const [byPost] = useMetrics(ENGAGEMENT, base ? { period: base, breakdowns: ['postId'], ...filter } : null);
  const perPost = useMetrics(PER_POST, base ? { period: base, breakdowns: ['postId'], ...filter } : null);
  const [byNetwork] = useMetrics(POSTS, base ? { period: base, breakdowns: ['network'], ...filter } : null);
  const span = headline[0]?.data?.period ?? null;
  const posts = useToolQuery('campaigns.list', span ? { from: span.from, to: span.to, types: ['social'] } : null);
  const best = useToolQuery('social.insights.best-time', accountId === ALL ? null : { accountId });
  const failed = [...headline, days, byPost, ...perPost, byNetwork].find((q) => q?.error)?.error ?? null;
  const summary = (id: string | null) => posts.data?.campaigns.find((c) => c.id === id)?.summary ?? null;
  const top = [...(byPost?.data?.rows ?? [])].filter((r) => r.value !== null).sort((a, b) => (b.value ?? 0) - (a.value ?? 0)).slice(0, 10);
  const figureOf = (i: number, id: string | null): string => {
    const value = perPost[i]?.data?.rows.find((r) => (r.key['postId'] ?? null) === id)?.value ?? null;
    return value === null ? '—' : format.number(value);
  };
  const connected = (accounts.data?.accounts ?? []).filter((a) => a.status !== 'disconnected');
  return (
    <div className="flex flex-col gap-4" data-testid="social-statistics">
      <div className="flex flex-wrap items-center gap-2">
        <Select value={accountId} onValueChange={setAccountId}>
          <SelectTrigger className="w-56" aria-label={t('marketing.accountFilter')} data-testid="stats-account">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('marketing.anyAccount')}</SelectItem>
            {connected.map((a) => (
              <SelectItem key={a.id} value={a.id}>
                {a.name} · {a.networkLabel}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <PeriodPicker value={period} onChange={setPeriod} zone={zone} testId="stats-period" />
      </div>
      {failed ? <Notice tone="danger" title={failed.message} data-testid="stats-error" /> : null}
      <div className="grid grid-cols-2 gap-2 md:grid-cols-4" data-testid="stats-figures">
        {HEADLINE.map((metric, i) => {
          const q = headline[i];
          const change = changeOf(q?.data);
          return <Stat key={metric} label={t(`marketing.stats.${metric}` as MessageKey)} value={q?.data ? text(q.data.total, q.data.unit) : '—'} loading={base !== null && q?.data === undefined && !q?.error} {...(change ? { change } : {})} />;
        })}
      </div>
      <div className="grid gap-4 lg:grid-cols-3">
        <Card title={t('marketing.stats.byDay')} className="lg:col-span-2">
          <div className="p-3">
            <SeriesColumns result={days?.data} label={t('marketing.stats.byDay')} testId="stats-series" />
          </div>
        </Card>
        <div className="flex min-w-0 flex-col gap-4">
          <Card title={t('marketing.stats.bestTime')}>
            <div className="flex flex-col gap-1 p-3" data-testid="stats-best-time">
              {accountId === ALL ? (
                <p className="text-body text-text-muted">{t('marketing.stats.pickAccount')}</p>
              ) : best.data?.best ? (
                <>
                  <p className="flex items-center gap-2 text-title-sm text-text">
                    <Icon icon={Clock} size="sm" className="text-text-muted" />
                    {t('marketing.stats.bestAt', { day: t(`marketing.slots.weekday.${String(best.data.best.weekday)}` as MessageKey), time: `${String(best.data.best.hour).padStart(2, '0')}:00` })}
                  </p>
                  <p className="text-small text-text-muted">{t('marketing.zone', { zone: best.data.timeZone })}</p>
                </>
              ) : best.data ? (
                <p className="text-body text-text-muted">{t('marketing.stats.noBest')}</p>
              ) : null}
            </div>
          </Card>
          <Card title={t('marketing.stats.byNetwork')}>
            <ul className="flex flex-col divide-y divide-border p-3" data-testid="stats-networks">
              {(byNetwork?.data?.rows ?? []).map((r) => (
                <li key={r.key['network'] ?? ''} className="flex h-row items-center justify-between gap-2 text-body">
                  <span className="truncate">{connected.find((a) => a.network === r.key['network'])?.networkLabel ?? r.key['network'] ?? '—'}</span>
                  <Mono>{t('marketing.stats.postsCount', { count: format.number(r.value ?? 0) })}</Mono>
                </li>
              ))}
              {byNetwork?.data && byNetwork.data.rows.length === 0 ? <li className="text-body text-text-muted">{t('marketing.stats.none')}</li> : null}
            </ul>
          </Card>
        </div>
      </div>
      <Card title={t('marketing.stats.topPosts')}>
        <div className="p-3">
          {top.length ? (
            <Table data-testid="stats-top-posts">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('marketing.kind.social')}</TableHead>
                  {PER_POST.map((metric) => (
                    <TableHead key={metric} className="text-end">
                      {t(`marketing.stats.${metric}` as MessageKey)}
                    </TableHead>
                  ))}
                  <TableHead className="text-end">{t('marketing.stats.social.engagement')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {top.map((r) => {
                  const id = r.key['postId'] ?? null;
                  return (
                    <TableRow
                      key={id ?? ''}
                      tabIndex={0}
                      className="cursor-pointer"
                      onClick={() => {
                        if (id && subAccountId) void navigate({ to: '/s/$subAccountId/marketing/posts/$postId', params: { subAccountId, postId: id } });
                      }}
                    >
                      <TableCell className="max-w-96 truncate">{summary(id) ?? t('marketing.untitled')}</TableCell>
                      {PER_POST.map((metric, i) => (
                        <TableCell key={metric} className="text-end">
                          <Mono>{figureOf(i, id)}</Mono>
                        </TableCell>
                      ))}
                      <TableCell className="text-end">
                        <Mono>{format.number(r.value ?? 0)}</Mono>
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          ) : byPost?.data ? (
            <p className="text-body text-text-muted">{t('marketing.stats.none')}</p>
          ) : null}
        </div>
      </Card>
    </div>
  );
}
