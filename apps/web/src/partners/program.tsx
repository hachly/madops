// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Notice, Tabs, TabsContent, TabsList, TabsTrigger } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { ArrowLeft, ExternalLink } from 'lucide-react';
import { useEffect, useState } from 'react';
import { ApiProvider, useSession } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { ProgramProvider, useProgram } from './context.tsx';
import { Pick, CopyLink, safeUrl, stack, Status } from './shared.tsx';
import { Overview } from './overview.tsx';
import { Agreements, Invitation, Plans } from './agreements.tsx';
import { Campaigns, Resources, Referrals, Recruits, Preferences } from './promotion.tsx';
import { Operators, Config, Discounts, Waivers } from './operator.tsx';
import { Transactions, Payouts, Buyouts } from './finance.tsx';

import { CloudConnection, pairingCode } from './cloud.tsx';

export function PartnerOperatorPage() {
  const { session } = useSession();
  const navigate = useNavigate();
  const { t } = useApp();
  useEffect(() => {
    if (!session?.operator) void navigate({ to: '/sign-in', search: { next: '/operator/partners' }, replace: true });
  }, [navigate, session]);
  if (!session?.operator) return null;
  return (
    <ApiProvider session={session} subAccountId={null}>
      <main className="min-h-dvh bg-bg py-6">
        <div className="mx-auto max-w-7xl px-4">
          <Button asChild variant="ghost">
            <Link to="/operator">
              <ArrowLeft className="size-4" />
              {t('operator.title')}
            </Link>
          </Button>
        </div>
        <PartnerPage admin />
      </main>
    </ApiProvider>
  );
}

export function PartnerPage({ admin = false }: { admin?: boolean }) {
  return (
    <div
      className="mx-auto flex w-full max-w-7xl flex-col gap-4 px-4 py-5 text-body text-text md:px-6"
      data-testid={admin ? 'partner-operator' : 'partner-program'}
    >
      <ProgramProvider admin={admin}>
        <Workspace />
      </ProgramProvider>
    </div>
  );
}

function Workspace() {
  const { t } = useApp();
  const { admin, data, account, allowed, links } = useProgram();
  const [tab, setTab] = useState('');
  const active = account?.status === 'active' && ['both', 'local'].includes(data.settings.mode);
  const signed = account && account.status !== 'pending';
  const canSeeFinance = allowed('finance') && (admin || signed);
  const canSeeTraffic = allowed('analytics') && (admin || signed);
  const local = ['both', 'local'].includes(data.settings.mode);
  const cloudUrl = safeUrl(data.settings.cloudUrl);
  const cloud = ['cloud', 'both'].includes(data.settings.mode) && allowed('owner');
  const views = [
    { key: 'overview', title: t('partner.overview'), content: <Overview />, show: canSeeFinance || canSeeTraffic },
    { key: 'partners', title: t('partner.partners'), content: <Operators />, show: admin },
    { key: 'plans', title: t('partner.plans'), content: <Plans />, show: admin },
    { key: 'invite', title: t('partner.invite'), content: <Invitation />, show: admin && local },
    { key: 'campaigns', title: t('partner.campaigns'), content: <Campaigns />, show: admin || (active && (allowed('analytics') || allowed('links'))) },
    { key: 'referrals', title: t('partner.referrals'), content: <Referrals />, show: canSeeTraffic },
    {
      key: 'recruits',
      title: t('partner.recruits'),
      content: <Recruits />,
      show: !admin && active && account?.terms.canRecruit && (allowed('analytics') || allowed('links')),
    },
    { key: 'ledger', title: t('partner.commissions'), content: <Transactions />, show: canSeeFinance },
    { key: 'payouts', title: t('partner.payouts'), content: <Payouts />, show: canSeeFinance || (signed && allowed('payouts')) },
    { key: 'buyouts', title: t('partner.buyouts'), content: <Buyouts />, show: admin },
    { key: 'agreements', title: t('partner.agreements'), content: <Agreements />, show: allowed('owner') && (admin || account) },
    { key: 'discounts', title: t('partner.discounts'), content: <Discounts />, show: admin || (active && allowed('links') && data.discounts.length > 0) },
    { key: 'waivers', title: t('partner.waivers'), content: <Waivers />, show: admin },
    { key: 'resources', title: t('partner.resources'), content: <Resources />, show: admin || (active && allowed('links')) },
    {
      key: 'settings',
      title: t('partner.settings'),
      content: admin ? (
        <Config />
      ) : (
        <>
          <Preferences />
          {pairingCode() === '' && <CloudConnection />}
        </>
      ),
      show: admin || (active && allowed('owner')),
    },
  ].filter((view) => view.show && (local || view.key === 'settings' || (!admin && signed && ['ledger', 'payouts', 'agreements'].includes(view.key))));
  const selected = views.find((v) => v.key === tab) ?? views[0];
  const pending = data.agreements.some((a) => !a.signedAt && !a.supersededAt && (!a.status || a.status === 'pending'));
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-3">
          <h1 className="text-title-lg">{admin ? t('agency.nav.partners') : account?.name || t('agency.nav.partners')}</h1>
          {account && (
            <>
              <Status value={account.status} />
              <span className="text-body text-text-secondary">{account.terms.planName}</span>
            </>
          )}
          {admin && <Badge>{data.settings.mode}</Badge>}
        </div>
        <div className="flex gap-2">
          {admin && local && selected?.key !== 'invite' && (
            <Button variant="primary" onClick={() => setTab('invite')}>
              {t('partner.invite')}
            </Button>
          )}
        </div>
      </div>
      {cloud && cloudUrl && (
        <Notice
          tone="info"
          title={t('partner.cloudProgram')}
          description={t('partner.cloudDescription')}
          action={
            <Button size="sm" asChild>
              <a href={cloudUrl} target="_blank" rel="noopener noreferrer">
                {t('partner.openCloud')}
                <ExternalLink className="size-4" />
              </a>
            </Button>
          }
        />
      )}
      {!admin && allowed('owner') && (pairingCode() !== '' || !views.some((v) => v.key === 'settings')) && <CloudConnection />}
      {local && pending && !admin && (active || account?.status === 'pending') && allowed('owner') && selected?.key !== 'agreements' && (
        <Notice tone="info" title={t('partner.pendingInvitation')} action={<Button onClick={() => setTab('agreements')}>{t('partner.review')}</Button>} />
      )}
      {active && account && allowed('links') && selected?.key === 'overview' && (
        <div className="rounded-xl border border-border bg-surface p-4">
          <CopyLink label={t('partner.link')} url={links.referral} />
        </div>
      )}
      {selected && (
        <Tabs
          value={selected.key}
          onValueChange={setTab}
          orientation={admin ? 'vertical' : 'horizontal'}
          className={admin ? 'flex flex-col gap-4 lg:flex-row' : 'min-w-0'}
        >
          <div className={admin ? 'lg:hidden' : 'mb-3 lg:hidden'}>
            <Pick label={t('partner.section')} value={selected.key} onChange={(e) => setTab(e.target.value)}>
              {views.map((v) => (
                <option value={v.key} key={v.key}>
                  {v.title}
                </option>
              ))}
            </Pick>
          </div>
          <TabsList
            className={admin ? 'hidden w-48 shrink-0 flex-col items-stretch gap-1 border-b-0 lg:flex' : 'mb-4 hidden flex-wrap gap-x-3 gap-y-1 lg:flex'}
            aria-label={t('agency.nav.partners')}
          >
            {views.map((view) => (
              <TabsTrigger
                className={
                  admin ? 'mb-0 shrink-0 justify-start rounded-md border-0 px-3 hover:bg-hover data-[state=active]:bg-selected' : 'shrink-0 whitespace-nowrap'
                }
                key={view.key}
                value={view.key}
              >
                {view.title}
              </TabsTrigger>
            ))}
          </TabsList>
          {views.map((view) => (
            <TabsContent className={stack + ' flex-1'} key={view.key} value={view.key}>
              {view.content}
            </TabsContent>
          ))}
        </Tabs>
      )}
      {!selected && !cloud && <Notice tone="info" title={t('partner.access')} />}
    </>
  );
}
