// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays, addMonths, firstDateOf } from '@mados/shared/local-time';
import { Card, Notice, Stat } from '@mados/ui';
import { useState } from 'react';
import { Area, AreaChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { today } from '../i18n/format.ts';
import { useApp } from '../app-context.tsx';
import { useProgram } from './context.tsx';
import { Grid, line, Pick } from './shared.tsx';
import { ReviewBalances } from './finance.tsx';
import { earned, sum, trafficTotals, type Data, type Entry } from './model.ts';

const ratio = (a: number, b: number) => (b > 0 ? ((100 * a) / b).toFixed(1) + '%' : '—');

function Earnings({ entries, currency }: { entries: Entry[]; currency: string }) {
  const { t, format } = useApp();
  const { money } = useProgram();
  const byMonth = new Map<string, number>();
  for (const e of entries) {
    const month = e.occurredAt.slice(0, 7);
    byMonth.set(month, (byMonth.get(month) ?? 0) + e.commission);
  }
  const thisMonth = firstDateOf(today('UTC'), 'month');
  const chart = Array.from({ length: 12 }, (_, i) => {
    const first = addMonths(thisMonth, i - 11);
    return { month: format.month(new Date(first)), value: byMonth.get(first.slice(0, 7)) ?? 0 };
  });
  return (
    <Card title={t('partner.trend')}>
      <div className="h-56 px-4 py-3 text-small">
        <ResponsiveContainer width="100%" height="100%">
          <AreaChart data={chart}>
            <CartesianGrid stroke="var(--border)" vertical={false} />
            <XAxis dataKey="month" minTickGap={28} axisLine={false} tickLine={false} tick={{ fill: 'var(--text-muted)' }} />
            <YAxis tickFormatter={(n: number) => money(n, currency)} tick={{ fill: 'var(--text-muted)' }} axisLine={false} tickLine={false} width={100} />
            <Tooltip
              content={({ payload, label }) => (
                <div className="rounded-md border border-border bg-surface p-2 shadow-md">
                  <div className="text-text-muted">{label}</div>
                  {money(Number(payload?.[0]?.value ?? 0), currency)}
                </div>
              )}
            />
            <Area
              dataKey="value"
              name={t('partner.commissions')}
              type="monotone"
              isAnimationActive={false}
              stroke="var(--chart-1)"
              strokeWidth={2}
              fill="var(--chart-1)"
              fillOpacity={0.12}
            />
          </AreaChart>
        </ResponsiveContainer>
      </div>
    </Card>
  );
}

function Breakdown({ clicks, dimension, label }: { clicks: Data['visits']; dimension: 'country' | 'source' | 'device'; label: string }) {
  const { t, format } = useApp();
  const totals = new Map<string, number>();
  for (const c of clicks) {
    const key = c[dimension] || t('partner.unknown');
    totals.set(key, (totals.get(key) ?? 0) + c.count);
  }
  const count = sum(clicks, (v) => v.count);
  return (
    <Card title={label}>
      <ul className="flex flex-col gap-3 p-4">
        {[...totals]
          .sort((a, b) => b[1] - a[1])
          .slice(0, 8)
          .map(([name, n]) => (
            <li key={name}>
              <div className="flex justify-between gap-2">
                <span className="truncate">{name}</span>
                <span className="tabular-nums">{format.number(n)}</span>
              </div>
              <progress className="h-1.5 w-full accent-accent" aria-label={name} max={Math.max(count, 1)} value={n} />
            </li>
          ))}
        {!count && <li className="text-text-muted">{t('partner.noTraffic')}</li>}
      </ul>
    </Card>
  );
}

export function Overview() {
  const { t, format } = useApp();
  const { allowed, data, money, admin, date } = useProgram();
  const [range, setRange] = useState('30');
  const [unit, setUnit] = useState(data.settings.currency);
  const finance = allowed('finance');
  const analytics = allowed('analytics');
  const currency = unit || 'USD';
  const currencies = new Set([
    data.settings.currency,
    ...data.ledger.map((e) => e.currency),
    ...data.referrals.map((r) => r.currency || data.settings.currency),
  ]);
  const rows = data.ledger.filter((e) => e.currency === currency);
  const ledger = rows.filter(earned);
  const from = Number(range) > 0 ? addDays(today('UTC'), 1 - Number(range)) : '';
  const visits = data.visits.filter((v) => v.day >= from);
  const clicks = visits.filter((v) => v.kind === 'click');
  const { total } = trafficTotals(visits);
  const signups = data.referrals.filter((r) => r.signedUpAt >= from && (r.tier === 1 || !r.tier));
  const paid = signups.filter((r) => r.firstPaidAt);
  const active = data.referrals.filter((r) => !r.risk && r.mrr > 0 && (r.currency || data.settings.currency) === currency);
  const projected = sum(active, (r) => r.mrrCommission);
  const unpaid = sum(
    ledger.filter((e) => !e.payoutId),
    (e) => e.commission,
  );
  return (
    <>
      {admin && (!data.settings.siteUrl || !data.settings.linkHost) && <Notice tone="info" title={t('partner.configure')} />}
      {finance && (
        <>
          {currencies.size > 1 && (
            <div className={line}>
              <Pick label={t('partner.displayCurrency')} value={unit} onChange={(e) => setUnit(e.target.value)}>
                {[...currencies].map((c) => (
                  <option key={c} value={c}>
                    {c}
                  </option>
                ))}
              </Pick>
            </div>
          )}
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
            <Stat label={t('partner.balance')} value={money(unpaid, currency)} />
            <Stat label={t('partner.monthlyCommission')} value={money(projected, currency)} />
            <Stat label={t('partner.active')} value={format.number(active.length)} />
            <Stat
              label={t('partner.paidTotal')}
              value={money(
                sum(
                  data.payouts.filter((p) => p.currency === currency),
                  (p) => p.amount,
                ),
                currency,
              )}
            />
            <ReviewBalances rows={rows} currency={currency} />
          </div>
          <Earnings entries={ledger} currency={currency} />
        </>
      )}
      {analytics && (
        <>
          <div className={line}>
            <h2 className="flex-1 text-title-md">{t('partner.traffic')}</h2>
            <Pick label={t('partner.period')} value={range} onChange={(e) => setRange(e.target.value)}>
              {[7, 30, 90].map((d) => (
                <option key={d} value={d}>
                  {t('partner.periodDays', { count: d })}
                </option>
              ))}
              <option value="0">{t('partner.allTime')}</option>
            </Pick>
          </div>
          <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
            <Stat label={t('partner.clicks')} value={format.number(total.click)} hint={t('partner.viewCount', { count: format.number(total.view) })} />
            <Stat label={t('partner.signups')} value={format.number(signups.length)} />
            <Stat label={t('partner.newPaid')} value={format.number(paid.length)} />
            <Stat label={t('partner.conversion')} value={ratio(paid.length, signups.length)} />
          </div>
          <div className="grid gap-3 lg:grid-cols-2">
            <Breakdown clicks={clicks} dimension="source" label={t('partner.source')} />
            <Breakdown clicks={clicks} dimension="country" label={t('partner.countries')} />
          </div>
        </>
      )}
      {!admin && data.notifications?.length > 0 && (
        <Grid
          title={t('partner.recent')}
          columns={[t('partner.date'), t('partner.message')]}
          rows={data.notifications.slice(0, 5).map((n) => ({ key: n.id, cells: [date(n.createdAt), n.message] }))}
        />
      )}
    </>
  );
}
