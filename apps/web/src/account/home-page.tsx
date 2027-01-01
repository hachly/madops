// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState, Icon, PageHeader, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { LayoutDashboard } from 'lucide-react';
import { Suspense, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import { useAllowed } from '../api/boot.ts';
import { moduleTools } from '../api/shell-tools.ts';
import type { ToolName } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { preloadable } from '../routes/intent.ts';
import { homeDashboard } from '../routes/screens.ts';
import { moduleIcons, moduleIds, moduleText } from '../menu.ts';
import type { DashboardState } from '../money/reporting/dashboard-part.tsx';
import { Bookings, MyTasks, Unread } from '../money/reporting/live-lists.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { pageOf, toolsOf, type MenuPage } from '../shell/menu-pages.ts';
import { useSwitchedOff } from '../shell/parked.tsx';
import { GetStarted } from './get-started.tsx';
import { ChooseSignIn } from './choose-sign-in.tsx';
import { HomeChecklist } from './onboarding.tsx';

const DashboardPart = preloadable(homeDashboard).View;

export function HomeScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="home" />;
  return <Home key={subAccountId} subAccountId={subAccountId} userId={api.session.userId} />;
}

const SPANS: Record<number, readonly string[]> = {
  1: ['md:col-span-2 xl:col-span-12'],
  2: ['xl:col-span-6', 'xl:col-span-6'],
  3: ['md:col-span-2 xl:col-span-5', 'xl:col-span-4', 'xl:col-span-3'],
};

const HOME_READS: readonly ToolName[] = ['dashboards.list', 'calendars.bookings.list', 'tasks.list', 'conversations.list', 'payments.orders.list', ...Object.values(moduleTools)];
const opensWith = (page: MenuPage | null, allowed: ReadonlySet<string>) => page !== null && toolsOf(page).some((tool) => allowed.has(tool));

function Home({ subAccountId, userId }: { subAccountId: string; userId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: DashboardState = useSearch({ strict: false });
  const go = (next: DashboardState) => void navigate({ to: '/s/$subAccountId/home', params: { subAccountId }, search: { ...search, ...next } });
  const { allowed, failed } = useAllowed(HOME_READS);
  const controls = useAllowed(['dashboards.list', 'dashboards.create', 'dashboards.summarize', 'ai.gateway.call']);
  const can = (tool: ToolName) => allowed?.has(tool);
  const dashboard = (failed || can('dashboards.list')) && (controls.allowed?.has('dashboards.list') ?? true);
  const alone = allowed && !dashboard;
  const list = { subAccountId, title: null, limit: 3 };
  const single = isSingleBusiness(useApi().session);
  const own = useToolQuery('clients.get', single ? null : { id: subAccountId }).data?.operatingBusiness === true || single;
  const [firstRun, setFirstRun] = useState<boolean | null>(null);
  const today = alone
    ? [
        can('calendars.bookings.list') ? (className: string) => <Bookings key="bookings" {...list} className={className} /> : null,
        can('conversations.list') ? (className: string) => <Unread key="unread" {...list} className={className} /> : null,
        can('tasks.list') ? (className: string) => <MyTasks key="tasks" {...list} userId={userId} className={className} /> : null,
      ].filter((tile) => tile !== null)
    : [];
  const switchedOff = useSwitchedOff();
  const areas = alone && today.length === 0 ? moduleIds.filter((id) => switchedOff(id) === null && opensWith(pageOf(id), allowed)) : null;
  return (
    <div className="flex flex-col" data-testid="module-home">
      <PageHeader title={t(moduleText('home').name)} />
      <div className="flex flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        {own && firstRun === true ? <ChooseSignIn /> : null}
        {own ? <GetStarted onOffered={setFirstRun} /> : null}
        {own && firstRun !== false ? null : <HomeChecklist subAccountId={subAccountId} />}
        {today.length ? <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-12">{today.map((tile, i) => tile(SPANS[today.length]?.[i] ?? ''))}</div> : null}
        {areas === null ? null : areas.length === 0 ? (
          <EmptyState icon={LayoutDashboard} title={t('home.noAreas')} description={t('home.noAreas.ask')} data-testid="home-no-areas" />
        ) : (
          <ul className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4" data-testid="home-areas">
            {areas.map((module) => (
              <li key={module}>
                <Link to="/s/$subAccountId/$module" params={{ subAccountId, module }} className="flex items-center gap-3 rounded-md border border-border bg-surface px-4 py-3 text-body-medium text-text hover:bg-hover">
                  <Icon icon={moduleIcons[module]} className="text-text-muted" />
                  {t(moduleText(module).name)}
                </Link>
              </li>
            ))}
          </ul>
        )}
        <Suspense fallback={<Skeleton className="h-control w-64" />}>
          {dashboard ? (
            <DashboardPart
              state={search}
              onChange={go}
              withPeriod
              canCreate={controls.allowed?.has('dashboards.create') ?? controls.failed}
              canSummarize={Boolean(controls.allowed?.has('dashboards.summarize') && controls.allowed.has('ai.gateway.call'))}
            />
          ) : null}
        </Suspense>
      </div>
    </div>
  );
}
