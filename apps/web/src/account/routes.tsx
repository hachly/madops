// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent, notFound, redirect } from '@tanstack/react-router';
import { validateWorkflowSearch } from '../automation/search.ts';
import { readSession } from '../api/session.ts';
import { rootRoute, subAccountRoute } from '../routes/base.tsx';
import { AccountScope } from '../shell/scope.tsx';
import type { CameFromSearch } from './sign-up/came-from.ts';
import { validateClientSearch, validateClientsSearch, validateHomeSearch, validateSnapshotsSearch, validateTemplatesSearch, validateWalletSearch } from './search.ts';
import { workApp } from './work-apps.ts';

const accountScreens = () => import('./screens.tsx');

const parent = () => subAccountRoute;

const home = createRoute({ getParentRoute: parent, path: 'home', validateSearch: validateHomeSearch, component: lazyRouteComponent(screens.home, 'HomeScreen') });
const wallet = createRoute({ getParentRoute: parent, path: 'wallet', validateSearch: validateWalletSearch, component: lazyRouteComponent(() => import('./wallet-page.tsx'), 'WalletScreen') });
const snapshots = createRoute({ getParentRoute: parent, path: 'snapshots', validateSearch: validateSnapshotsSearch, component: lazyRouteComponent(() => import('./snapshots-page.tsx'), 'SnapshotsScreen') });

const agency = createRoute({
  getParentRoute: () => rootRoute,
  path: '/agency',
  beforeLoad: ({ location }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error
    if (!readSession()) throw redirect({ to: '/sign-in', search: { next: location.href } });
  },
  component: lazyRouteComponent(() => import('./agency-shell.tsx'), 'AgencyShell'),
});
const agencyHome = createRoute({ getParentRoute: () => agency, path: '/', component: lazyRouteComponent(() => import('./agency-pages.tsx'), 'AgencyDashboard') });
const agencyWorkflows = createRoute({ getParentRoute: () => agency, path: 'workflows', component: lazyRouteComponent(() => import('../automation/workflows/agency-list.tsx'), 'AgencyWorkflows') });
const agencyWorkflow = createRoute({ getParentRoute: () => agency, path: 'workflows/$workflowId', validateSearch: validateWorkflowSearch, component: lazyRouteComponent(() => import('../automation/workflows/editor-page.tsx'), 'WorkflowScreen') });
const agencyClients = createRoute({ getParentRoute: () => agency, path: 'sub-accounts', validateSearch: validateClientsSearch, component: lazyRouteComponent(() => import('./clients-list.tsx'), 'ClientsListPage') });
const agencyClient = createRoute({ getParentRoute: () => agency, path: 'sub-accounts/$clientId', validateSearch: validateClientSearch, component: lazyRouteComponent(() => import('./client-page.tsx'), 'ClientPage') });
const agencyScheduledReports = createRoute({ getParentRoute: () => agency, path: 'sub-accounts/scheduled-reports', component: lazyRouteComponent(() => import('./scheduled-reports-page.tsx'), 'ScheduledReportsPage') });
const toSubAccounts = ({ location }: { location: { href: string } }) => {
  // eslint-disable-next-line @typescript-eslint/only-throw-error
  throw redirect({ href: location.href.replace('/agency/clients', '/agency/sub-accounts'), replace: true });
};
const oldClients = createRoute({ getParentRoute: () => agency, path: 'clients', beforeLoad: toSubAccounts });
const oldClient = createRoute({ getParentRoute: () => agency, path: 'clients/$clientId', beforeLoad: toSubAccounts });
const oldScheduledReports = createRoute({ getParentRoute: () => agency, path: 'clients/scheduled-reports', beforeLoad: toSubAccounts });
const agencyPlans = createRoute({ getParentRoute: () => agency, path: 'plans', component: lazyRouteComponent(() => import('./selling-pages.tsx'), 'ClientPlansPage') });
const agencyReselling = createRoute({ getParentRoute: () => agency, path: 'reselling', component: lazyRouteComponent(() => import('./selling-pages.tsx'), 'ResellingPage') });
const agencyRebilling = createRoute({ getParentRoute: () => agency, path: 'rebilling', component: lazyRouteComponent(() => import('./selling-pages.tsx'), 'RebillingPage') });
const agencyWallet = createRoute({ getParentRoute: () => agency, path: 'wallet', validateSearch: validateWalletSearch, component: lazyRouteComponent(() => import('./wallet-page.tsx'), 'AccountWalletPage') });
const agencySnapshots = createRoute({ getParentRoute: () => agency, path: 'snapshots', validateSearch: validateSnapshotsSearch, component: lazyRouteComponent(() => import('./snapshots-page.tsx'), 'SnapshotsPage') });
const agencyApprovals = createRoute({ getParentRoute: () => agency, path: 'approvals', component: lazyRouteComponent(() => import('../pages/approvals-page.tsx'), 'ApprovalsPage') });
const agencyTemplates = createRoute({ getParentRoute: () => agency, path: 'templates', validateSearch: validateTemplatesSearch, component: lazyRouteComponent(() => import('./templates-page.tsx'), 'TemplatesPage') });
const agencyPartners = createRoute({ getParentRoute: () => agency, path: 'partners', component: lazyRouteComponent(() => import('../partners/program.tsx'), 'PartnerPage') });
const agencyReports = createRoute({ getParentRoute: () => agency, path: 'reports', validateSearch: (search: Record<string, unknown>): { report?: string } => (typeof search['report'] === 'string' && search['report'] ? { report: search['report'] } : {}), component: lazyRouteComponent(() => import('./agency-reports-page.tsx'), 'AgencyReportsPage') });
const agencySharedItems = createRoute({ getParentRoute: () => agency, path: 'shared-items', component: lazyRouteComponent(() => import('./shared-items-page.tsx'), 'SharedItemsPage') });
const agencySettings = createRoute({ getParentRoute: () => agency, path: 'settings', component: lazyRouteComponent(() => import('./agency-settings.tsx'), 'AgencySettingsPage') });
const agencySettingsSection = createRoute({
  getParentRoute: () => agency,
  path: 'settings/$section',
  beforeLoad: async ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error
    if (!(await import('./agency-settings.tsx')).isAgencySection(params.section)) throw notFound();
  },
  component: lazyRouteComponent(() => import('./agency-settings.tsx'), 'AgencySettingsPage'),
});

const signUp = createRoute({
  getParentRoute: () => rootRoute,
  path: '/sign-up',
  validateSearch: (search: Record<string, unknown>): { plan?: string; cycle?: string; identity?: string; id?: string; token?: string; failed?: string; next?: string } & CameFromSearch =>
    Object.fromEntries(['plan', 'cycle', 'identity', 'id', 'token', 'failed', 'next', 'source', 'campaign', 'landing', 'utm_source', 'utm_campaign'].map((key) => { const value = search[key]; return [key, ['string', 'number', 'boolean'].includes(typeof value) && value !== '' ? String(value) : undefined]; })),
  component: lazyRouteComponent(accountScreens, 'SignUpPage'),
});
const source = createRoute({ getParentRoute: () => rootRoute, path: '/source', component: lazyRouteComponent(() => import('./source-page.tsx'), 'SourcePage') });
const firstRun = createRoute({ getParentRoute: () => rootRoute, path: '/first-run', component: lazyRouteComponent(() => import('./sign-up.tsx'), 'FirstRunPage') });

const sharedSnapshot = createRoute({ getParentRoute: () => rootRoute, path: '/snapshots/shared/$token', component: lazyRouteComponent(() => import('./shared-snapshot.tsx'), 'SharedSnapshotScreen') });

const installApp = createRoute({ getParentRoute: () => rootRoute, path: '/install/$developerAppId/$linkToken', component: lazyRouteComponent(() => import('./install-app.tsx'), 'InstallAppPage') });
const connectApp = createRoute({
  getParentRoute: () => rootRoute,
  path: '/connect/$provider',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error
    if (!workApp(params.provider)) throw notFound();
  },
  component: lazyRouteComponent(() => import('./connect-app.tsx'), 'ConnectAppPage'),
});

const handover = createRoute({
  getParentRoute: () => rootRoute,
  path: '/handover',
  validateSearch: (search: Record<string, unknown>): { token?: string; id?: string } => ({ ...(typeof search['token'] === 'string' ? { token: search['token'] } : {}), ...(typeof search['id'] === 'string' ? { id: search['id'] } : {}) }),
  component: lazyRouteComponent(() => import('./handover-page.tsx'), 'HandoverPage'),
});

export const routes = [home, wallet, snapshots] as const;
export const rootRoutes = [
  source,
  signUp,
  firstRun,
  sharedSnapshot,
  installApp,
  handover,
  connectApp,
  agency.addChildren([agencyHome, agencyWorkflows, agencyWorkflow, agencyClients, agencyScheduledReports, agencyClient, oldClients, oldScheduledReports, oldClient, agencyPlans, agencyReselling, agencyRebilling, agencyWallet, agencySnapshots, agencyTemplates, agencySharedItems, agencyPartners, agencyReports, agencyApprovals, agencySettings, agencySettingsSection]),
] as const;

export { AccountScope };
