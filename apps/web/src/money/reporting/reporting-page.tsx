// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, PageHeader } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { LayoutDashboard } from 'lucide-react';
import { Suspense, useEffect } from 'react';
import { AppLink } from '../../account/parts.tsx';
import { useOptionalApi } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReportsView } from './report-list.tsx';
import { preloadable } from '../../routes/intent.ts';
import { reportingTabs } from '../../routes/tabs.ts';
import { LoadingRows } from '../common.tsx';
import { validateHomeSearch } from '../../account/search.ts';
import type { ReportingSearch, ReportingSearchChange } from '../search.ts';

const { View: StaffReport } = preloadable(reportingTabs.staff);
const { View: AppointmentReport } = preloadable(reportingTabs.appointments);
const { View: AttributionReport } = preloadable(reportingTabs.attribution);
const { View: CallReport } = preloadable(reportingTabs.calls);
const { View: ConversationReport } = preloadable(reportingTabs.conversations);

export function ReportingScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="reporting" />;
  return <Reporting key={subAccountId} subAccountId={subAccountId} />;
}

function Reporting({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: ReportingSearch = useSearch({ strict: false });
  const view = search.view ?? 'reports';
  const go = (next: ReportingSearchChange) => void navigate({ to: '/s/$subAccountId/reporting', params: { subAccountId }, search: Object.fromEntries(Object.entries({ ...search, ...next }).filter(([, v]) => v !== undefined)) as ReportingSearch });
  const toHome = search.view === undefined && search.dashboard !== undefined;
  const toAgency = search.view === 'agency';
  useEffect(() => {
    if (toAgency) void navigate({ href: search.report ? `/agency/reports?report=${encodeURIComponent(search.report)}` : '/agency/reports', replace: true });
    else if (toHome) void navigate({ to: '/s/$subAccountId/home', params: { subAccountId }, search: validateHomeSearch({ ...search }), replace: true });
  }, [toHome, toAgency, navigate, subAccountId, search]);
  if (toHome || toAgency) return null;
  const Detail = view === 'attribution' ? AttributionReport : view === 'appointments' ? AppointmentReport : view === 'staff' ? StaffReport : view === 'calls' ? CallReport : null;
  if (Detail) return <Suspense fallback={<LoadingRows />}><Detail search={search} go={go} /></Suspense>;
  if (view === 'conversations') return <Suspense fallback={<LoadingRows />}><ConversationReport /></Suspense>;
  return (
    <div className="flex min-h-full flex-col" data-testid="reporting-page">
      <PageHeader
        title={t('module.reporting')}
        actions={
          view === 'reports' ? (
            <Button asChild variant="ghost">
              <AppLink href={`/s/${subAccountId}/home`} data-testid="reporting-dashboards">
                <Icon icon={LayoutDashboard} size="sm" />
                {t('money.report.dashboards')}
              </AppLink>
            </Button>
          ) : null
        }
      />
      <div className="px-4 py-3 md:px-6 md:pb-6">
        <ReportsView scope="sub-account" reportId={search.report ?? null} onOpen={(id) => go({ report: id ?? '' })} />
      </div>
    </div>
  );
}
