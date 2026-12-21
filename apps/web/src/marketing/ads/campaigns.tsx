// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Input, Notice, Skeleton, Table, TableBody, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Activity, Eye, Megaphone, Plug, RefreshCw, Search, SearchX } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import type { AdTabProps } from './ad-manager.tsx';
import { AD_READS, AdIf } from './common.tsx';
import { NetworkPicker, PillSelect } from './campaigns-filters.tsx';
import { AdPeriodPicker, NO_PERIOD, useAdPeriod } from './campaigns-parts.tsx';
import { CampaignRow } from './campaigns-row.tsx';
import { AD_SHOWS, type AdStatus, type AdsSearch } from './search.ts';

const ALL = 'all';
const STATUS_ORDER: readonly AdStatus[] = ['active', 'draft', 'in-review', 'paused', 'rejected', 'ended'];
const LIMIT = 200;

export function CampaignsTab({ subAccountId, search, set }: AdTabProps) {
  const { t, format } = useApp();
  const act = useAct();
  const period = useAdPeriod(search);
  const accounts = useToolQuery('ad-accounts.list', {});
  const networks = useMemo(() => [...new Set((accounts.data?.adAccounts ?? []).map((a) => a.network))], [accounts.data]);
  const input: ToolInput<'ad-campaigns.list'> = {
    ...(search.networks ? { networks: search.networks } : {}),
    ...(search.status ? { delivery: search.status } : {}),
    ...(search.show ? { outside: search.show === 'outside' } : {}),
    ...(search.q ? { q: search.q } : {}),
    from: period.from,
    to: period.to,
    limit: LIMIT,
  };
  const list = useToolQuery('ad-campaigns.list', input);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [syncing, setSyncing] = useState(false);
  const filtered = Boolean(search.networks || search.status || search.show || search.q || period.chosen);

  const refresh = async () => {
    setSyncing(true);
    await act({
      tool: 'ads.sync',
      input: {},
      done: (r) => {
        const failed = r.results.filter((x) => x.status !== 'synced');
        return failed.length ? t('ads.campaigns.syncedSome', { count: format.number(failed.length), reason: failed.map((x) => x.reason ?? '').filter(Boolean).join(' ') }) : t('ads.campaigns.synced');
      },
      refresh: AD_READS,
      undoable: false,
    });
    setSyncing(false);
  };

  if (accounts.data && accounts.data.adAccounts.length === 0)
    return (
      <Card data-flat>
        <EmptyState
          icon={Plug}
          title={t('ads.campaigns.noAccountTitle')}
          action={
            <Button variant="primary" onClick={() => set({ tab: 'settings' })} data-testid="ads-campaigns-connect">
              {t('ads.campaigns.noAccountAction')}
            </Button>
          }
          data-testid="ads-campaigns-no-account"
        />
      </Card>
    );

  const statusOptions = [{ value: ALL, label: t('ads.campaigns.status.all') }, ...STATUS_ORDER.map((s) => ({ value: s, label: t(`ads.campaigns.status.${s}` as MessageKey) }))];
  const showOptions = [{ value: ALL, label: t('ads.campaigns.show.all') }, ...AD_SHOWS.map((s) => ({ value: s, label: t(`ads.campaigns.show.${s}` as MessageKey) }))];
  const rows = list.data?.adCampaigns ?? [];

  return (
    <Card>
      <div className="flex flex-col gap-3 p-4 pb-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <NetworkPicker networks={networks} value={search.networks} onChange={(next) => set({ networks: next })} />
          <AdPeriodPicker search={search} set={set} testId="ads-campaigns-period" />
        </div>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <PillSelect icon={Activity} label={t('ads.campaigns.statusLabel')} value={search.status ?? ALL} options={statusOptions} onChange={(v) => set({ status: v === ALL ? undefined : (v as AdStatus) })} testId="ads-campaigns-status" />
            <PillSelect icon={Eye} label={t('ads.campaigns.showLabel')} value={search.show ?? ALL} options={showOptions} onChange={(v) => set({ show: v === ALL ? undefined : (v as NonNullable<AdsSearch['show']>) })} testId="ads-campaigns-show" />
          </div>
          <div className="flex items-center gap-2">
            <SearchBox value={search.q} onChange={(q) => set({ q })} />
            <Button variant="secondary" size="icon" aria-label={t('ads.campaigns.refresh')} title={t('ads.campaigns.refresh')} disabled={syncing} onClick={() => void refresh()} data-testid="ads-campaigns-refresh">
              <Icon icon={RefreshCw} size="sm" className={syncing ? 'animate-spin' : undefined} />
            </Button>
          </div>
        </div>
      </div>

      <div className="px-4 pb-4">
        {list.error && list.data === undefined ? (
          <Notice
            tone="danger"
            title={t('ads.campaigns.readError')}
            description={list.error.message}
            action={
              <Button size="sm" onClick={() => void list.refresh()}>
                {t('records.retry')}
              </Button>
            }
            data-testid="ads-campaigns-error"
          />
        ) : list.data === undefined ? (
          <div className="flex flex-col gap-2" aria-busy="true" data-testid="ads-campaigns-loading">
            <Skeleton className="h-row w-full" />
            <Skeleton className="h-row w-full" />
            <Skeleton className="h-row w-full" />
          </div>
        ) : rows.length === 0 ? (
          filtered ? (
            <EmptyState
              icon={SearchX}
              title={t('ads.campaigns.noMatchTitle')}
              action={
                <Button onClick={() => set({ networks: undefined, status: undefined, show: undefined, q: undefined, ...NO_PERIOD })} data-testid="ads-campaigns-clear">
                  {t('ads.campaigns.clearFilters')}
                </Button>
              }
              data-testid="ads-campaigns-no-match"
            />
          ) : (
            <EmptyState
              icon={Megaphone}
              title={t('ads.campaigns.emptyTitle')}
              action={
                <AdIf tool="ad-campaigns.create">
                  <Button variant="primary" onClick={() => set({ create: true })} data-testid="ads-campaigns-empty-create">
                    {t('ads.create')}
                  </Button>
                </AdIf>
              }
              data-testid="ads-campaigns-empty"
            />
          )
        ) : (
          <div className="flex flex-col gap-2">
            <div className="overflow-x-auto">
              <Table aria-label={t('ads.campaigns.table')} aria-busy={list.refreshing} data-testid="ads-campaigns-table">
                <TableHeader>
                  <TableRow className="hover:bg-surface-subtle">
                    <TableHead className="w-10">
                      <span className="sr-only">{t('ads.campaigns.expand')}</span>
                    </TableHead>
                    <TableHead>{t('ads.campaigns.col.name')}</TableHead>
                    <TableHead>{t('ads.campaigns.col.objective')}</TableHead>
                    <TableHead>{t('ads.campaigns.col.budget')}</TableHead>
                    <TableHead>{t('ads.campaigns.col.status')}</TableHead>
                    <TableHead>{t('ads.campaigns.col.created')}</TableHead>
                    <TableHead>{t('ads.campaigns.col.updated')}</TableHead>
                    <TableHead>{t('ads.campaigns.col.madeIn')}</TableHead>
                    <TableHead className="w-12">
                      <span className="sr-only">{t('ads.campaigns.col.actions')}</span>
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {rows.map((c) => (
                    <CampaignRow
                      key={c.id}
                      subAccountId={subAccountId}
                      campaign={c}
                      period={period}
                      open={open.has(c.id)}
                      onToggle={() =>
                        setOpen((was) => {
                          const next = new Set(was);
                          if (!next.delete(c.id)) next.add(c.id);
                          return next;
                        })
                      }
                    />
                  ))}
                </TableBody>
              </Table>
            </div>
            {rows.length >= LIMIT ? <p className="text-small text-text-muted">{t('ads.campaigns.capped', { count: format.number(LIMIT) })}</p> : null}
          </div>
        )}
      </div>
    </Card>
  );
}

function Card({ children }: { children: ReactNode }) {
  return (
    <div className="flex flex-col" data-testid="ads-campaigns">
      {children}
    </div>
  );
}

function SearchBox({ value, onChange }: { value: string | undefined; onChange: (q: string | undefined) => void }) {
  const { t } = useApp();
  const [text, setText] = useState(value ?? '');
  const latest = useRef(onChange);
  useEffect(() => {
    latest.current = onChange;
  });
  useEffect(() => setText(value ?? ''), [value]);
  useEffect(() => {
    const next = text.trim() === '' ? undefined : text.trim();
    if (next === value) return;
    const timer = setTimeout(() => latest.current(next), 300);
    return () => clearTimeout(timer);
  }, [text, value]);
  return (
    <div className="relative w-full sm:w-64">
      <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
      <Input type="search" className="ps-8" value={text} placeholder={t('ads.campaigns.search')} aria-label={t('ads.campaigns.search')} onChange={(e) => setText(e.target.value)} data-testid="ads-campaigns-search" />
    </div>
  );
}
