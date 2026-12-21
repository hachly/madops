// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Card,
  EmptyState,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Stat,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { useLocation, useNavigate } from '@tanstack/react-router';
import { Building2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useAllowed } from '../api/boot.ts';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { usePhone } from '../shared/use-phone.ts';
import { touchRecent } from '../shell/scope.tsx';
import { AppLink, Loaded, moneyText, type Money } from './parts.tsx';
import { AgencySetupGuide } from './agency-setup.tsx';
import { ChooseSignIn } from './choose-sign-in.tsx';
import { GetStartedIn } from './get-started.tsx';
import { OnboardingVideo } from './onboarding-video.tsx';

export interface ClientPlan {
  id: string;
  brandId: string;
  name: string;
  price: Money;
  interval: 'month' | 'year';
}

type Period = 'this-month' | 'last-month';

function periodRange(period: Period): { from: string; to: string } | Record<string, never> {
  if (period === 'this-month') return {};
  const now = new Date();
  const first = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - 1, 1));
  const last = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), 0));
  const day = (d: Date) => d.toISOString().slice(0, 10);
  return { from: day(first), to: day(last) };
}

function OpenOperatingBusiness() {
  const api = useApi();
  const { t } = useApp();
  const [attempt, setAttempt] = useState(0);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let mounted = true;
    void api.change('accounts.operating-business.open', {}).then(() => {
      api.cache.invalidate('account.home.get', 'clients.list');
    }).catch(() => {
      if (mounted) setFailed(true);
    });
    return () => { mounted = false; };
  }, [api, attempt]);
  return (
    <div className="flex items-center gap-2" role="status" data-testid="agency-opening-business">
      {failed ? <><span>{t('agency.clients.openOwnFailed')}</span><Button size="sm" variant="secondary" onClick={() => { setFailed(false); setAttempt(attempt + 1); }}>{t('records.retry')}</Button></> : t('agency.clients.openingOwn')}
    </div>
  );
}

export function AgencyDashboard() {
  const { t, format } = useApp();
  const { session } = useApi();
  const { openClient } = useOpenClient();
  const { allowed } = useAllowed(['clients.create']);
  const [period, setPeriod] = useState<Period>('this-month');
  const home = useToolQuery('account.home.get', periodRange(period));
  const totals = home.data?.totals;
  const revenue = (amounts: readonly Money[]) => {
    const shown = amounts.length > 1 ? amounts.filter((m) => m.amountMicros !== 0) : amounts;
    return shown.length > 0 ? moneyText(format, shown) : format.number(0);
  };
  const phone = usePhone();
  const welcome = useLocation({ select: (location) => new URLSearchParams(location.searchStr).get('welcome') === '1' });
  const ownBusiness = home.data?.clients.find((c) => c.operatingBusiness)?.subAccountId ?? null;
  const [firstRun, setFirstRun] = useState<boolean | null>(null);
  const firstRunKnown = firstRun !== null || (home.data !== undefined && ownBusiness === null);
  const video = home.data?.onboardingVideo;
  const [watching, setWatching] = useState(false);
  const asksVideo = useLocation({ select: (location) => new URLSearchParams(location.searchStr).get('video') === '1' });
  const hasVideo = video !== undefined;
  useEffect(() => {
    if (asksVideo && hasVideo) setWatching(true);
  }, [asksVideo, hasVideo]);
  return (
    <div className="flex flex-col" data-testid="agency-dashboard">
      <PageHeader
        title={t('agency.nav.dashboard')}
        actions={
          <div>
            <Select value={period} onValueChange={(v) => setPeriod(v as Period)}>
              <SelectTrigger className="h-control w-auto gap-1 border-transparent bg-transparent px-2 shadow-none hover:bg-hover" aria-label={t('agency.dashboard.period')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="this-month">{t('agency.dashboard.thisMonth')}</SelectItem>
                <SelectItem value="last-month">{t('agency.dashboard.lastMonth')}</SelectItem>
              </SelectContent>
            </Select>
          </div>
        }
      />
      <div className="flex flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        {home.data?.canOpenOperatingBusiness && <OpenOperatingBusiness />}
        {welcome && firstRunKnown && firstRun !== true ? (
          <div className="flex flex-col gap-1" data-testid="agency-welcome">
            <h2 className="text-title-lg text-text">{t('agency.welcome.title')}</h2>
            <p className="text-body wrap-anywhere text-text">{t('signUpPage.workspaceAddress', { address: session.host })}</p>
          </div>
        ) : null}
        {welcome || firstRun === true ? <ChooseSignIn /> : null}
        {ownBusiness ? <GetStartedIn subAccountId={ownBusiness} onOffered={setFirstRun} onWatchVideo={video ? () => setWatching(true) : undefined} /> : null}
        {firstRunKnown && firstRun !== true ? (
          <AgencySetupGuide clients={home.data ? home.data.clients.filter((c) => !c.operatingBusiness).length : null} ownBusiness={ownBusiness} onWatchVideo={video ? () => setWatching(true) : undefined} />
        ) : null}
        <OnboardingVideo video={video} open={watching} onOpenChange={setWatching} opensItself={firstRunKnown} />
        <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
          <Stat label={t('agency.dashboard.clients')} value={home.data ? format.number(home.data.clients.length) : ''} loading={home.loading} />
          <Stat label={t('home.newContacts')} value={totals ? format.number(totals.newContacts) : ''} loading={home.loading} />
          <Stat label={t('home.bookedAppointments')} value={totals ? format.number(totals.bookedAppointments) : ''} loading={home.loading} />
          <Stat label={t('home.wonRevenue')} value={totals ? revenue(totals.wonRevenue) : ''} loading={home.loading} />
        </div>
        <Card data-flat className="-mx-4" title={t('agency.dashboard.byClient')}>
          <Loaded query={home}>
            {(data) =>
              data.clients.length === 0 ? (
                <EmptyState
                  icon={Building2}
                  title={t('agency.clients.empty')}
                  action={allowed?.has('clients.create') ? <AppLink href="/agency/sub-accounts?create=1">{t('agency.clients.create')}</AppLink> : null}
                />
              ) : phone ? (
                <ul className="flex flex-col" data-testid="agency-dashboard-clients">
                  {data.clients.map((c) => (
                    <li key={c.subAccountId} className="relative flex items-center gap-3 border-t border-border px-4 py-2.5">
                      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <button type="button" className="truncate text-start text-body-medium text-text after:absolute after:inset-0" onClick={() => openClient(c.subAccountId)}>
                          {c.name}
                        </button>
                        <span className="truncate text-small text-text-secondary">
                          {t('agency.dashboard.figures', {
                            contacts: format.number(c.figures.newContacts),
                            booked: format.number(c.figures.bookedAppointments),
                            won: revenue(c.figures.wonRevenue),
                          })}
                        </span>
                      </div>
                      {c.needsAttention ? <Badge tone="warning">{c.needsAttention}</Badge> : null}
                    </li>
                  ))}
                </ul>
              ) : (
                <Table data-testid="agency-dashboard-clients">
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('agency.clients.name')}</TableHead>
                      <TableHead>{t('shell.needsAttention.label')}</TableHead>
                      <TableHead>{t('home.newContacts')}</TableHead>
                      <TableHead>{t('home.bookedAppointments')}</TableHead>
                      <TableHead>{t('home.wonRevenue')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.clients.map((c) => (
                      <TableRow key={c.subAccountId} className="cursor-pointer" onClick={() => openClient(c.subAccountId)}>
                        <TableCell>
                          <button type="button" className="font-medium text-text hover:underline" onClick={() => openClient(c.subAccountId)}>
                            {c.name}
                          </button>
                        </TableCell>
                        <TableCell>{c.needsAttention ? <Badge tone="warning">{c.needsAttention}</Badge> : <span className="text-text-muted">0</span>}</TableCell>
                        <TableCell className="font-mono">{format.number(c.figures.newContacts)}</TableCell>
                        <TableCell className="font-mono">{format.number(c.figures.bookedAppointments)}</TableCell>
                        <TableCell className="font-mono">{revenue(c.figures.wonRevenue)}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )
            }
          </Loaded>
        </Card>
      </div>
    </div>
  );
}

export function useOpenClient() {
  const navigate = useNavigate();
  const api = useApi();
  return {
    openClient: (id: string) => {
      touchRecent(api.session.userId, id);
      void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: id, module: 'home' } });
    },
  };
}
