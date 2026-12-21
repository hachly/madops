// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createRoute, lazyRouteComponent, notFound, redirect, useParams } from '@tanstack/react-router';
import { createRouter, parseSearchWith, stringifySearchWith } from '@tanstack/react-router';
import * as account from './account/routes.tsx';
import * as ai from './ai/routes.tsx';
import { readSignInInfo } from './api/oidc.ts';
import { readSession } from './api/session.ts';
import { RouteError } from './shell/stale-build.tsx';
import * as automation from './automation/routes.tsx';
import * as crm from './crm/routes.tsx';
import * as marketing from './marketing/routes.tsx';
import { settingsSection } from './areas/index.ts';
import { isModuleId } from './menu.ts';
import * as messaging from './messaging/routes.tsx';
import * as money from './money/routes.tsx';
import * as portal from './portal/routes.tsx';
import * as sites from './sites/routes.tsx';
import { ModulePage } from './pages/module-page.tsx';
import { isSettingsSection, SettingsPage } from './pages/settings-page.tsx';
import { ModuleSettingsPage, moduleSettingsSection } from './pages/module-settings-page.tsx';
import { memberRoute, rootRoute, subAccountRoute } from './routes/base.tsx';
import { landingOf } from './routes/home.ts';
import { memberRoutes } from './portal/member.tsx';

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/',
  beforeLoad: async () => {
    const landing = await landingOf(readSession());
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router redirects by throwing
    if ('href' in landing) throw redirect({ href: landing.href });
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router redirects by throwing
    throw redirect(landing);
  },
});

function text(search: Record<string, unknown>, key: string): string | undefined {
  const value = search[key];
  return typeof value === 'string' ? value : undefined;
}

const signInRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/sign-in',
  validateSearch: (search: Record<string, unknown>): { next?: string; authRequest?: string; handover?: string; connect?: string } => {
    const next = text(search, 'next');
    const authRequest = text(search, 'authRequest');
    const handover = text(search, 'handover');
    const connect = text(search, 'connect');
    return { ...(next === undefined ? {} : { next }), ...(authRequest === undefined ? {} : { authRequest }), ...(handover === undefined ? {} : { handover }), ...(connect === undefined ? {} : { connect }) };
  },
  loader: () => {
    void readSignInInfo();
  },
  component: lazyRouteComponent(() => import('./pages/sign-in-page.tsx'), 'SignInPage'),
});

const signInExternalRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/sign-in/external',
  validateSearch: (search: Record<string, unknown>): { authRequest: string; provider: string; id?: string; token?: string; failed?: string } => {
    const id = text(search, 'id');
    const token = text(search, 'token');
    const failed = text(search, 'failed');
    return {
      authRequest: text(search, 'authRequest') ?? '',
      provider: text(search, 'provider') ?? '',
      ...(id === undefined ? {} : { id }),
      ...(token === undefined ? {} : { token }),
      ...(failed === undefined ? {} : { failed }),
    };
  },
  component: lazyRouteComponent(() => import('./account/sign-in/auth-request.tsx'), 'SignInExternalScreen'),
});

const signBackRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/sign-in/social',
  validateSearch: (search: Record<string, unknown>): { provider: string; from?: string; failed?: string } => {
    const from = text(search, 'from');
    const failed = text(search, 'failed');
    return { provider: text(search, 'provider') ?? '', ...(from === undefined ? {} : { from }), ...(failed === undefined ? {} : { failed }) };
  },
  component: lazyRouteComponent(() => import('./account/sign-in/sign-back.tsx'), 'SignBackScreen'),
});

const signInCallbackRoute = createRoute({ getParentRoute: () => rootRoute, path: '/sign-in/callback', component: lazyRouteComponent(() => import('./account/sign-in/callback.tsx'), 'SignInCallback') });

const passwordResetRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/sign-in/reset',
  validateSearch: (search: Record<string, unknown>): { email?: string } => {
    const email = text(search, 'email');
    return email === undefined ? {} : { email };
  },
  component: lazyRouteComponent(() => import('./account/sign-in/password-reset.tsx'), 'PasswordResetScreen'),
});

const invitationOpenRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/auth/invitations/open',
  validateSearch: (search: Record<string, unknown>): { token: string } => ({ token: text(search, 'token') ?? '' }),
  component: lazyRouteComponent(() => import('./account/sign-in/invitation.tsx'), 'InvitationOpenScreen'),
});

const passwordResetOpenRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/auth/password-reset/open',
  validateSearch: (search: Record<string, unknown>): { token: string } => ({ token: text(search, 'token') ?? '' }),
  component: lazyRouteComponent(() => import('./account/sign-in/password-reset.tsx'), 'PasswordResetOpenScreen'),
});

const emailConfirmRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/auth/email/confirm',
  validateSearch: (search: Record<string, unknown>): { token: string } => ({ token: text(search, 'token') ?? '' }),
  component: lazyRouteComponent(() => import('./account/sign-in/email-confirm.tsx'), 'EmailConfirmScreen'),
});

function ModuleScreen() {
  const { subAccountId, module } = useParams({ from: '/s/$subAccountId/$module' });
  if (!isModuleId(module)) return null;
  return module === 'settings' ? <SettingsPage subAccountId={subAccountId} /> : <ModulePage module={module} />;
}

function SettingsSectionScreen() {
  const { subAccountId, section } = useParams({ from: '/s/$subAccountId/settings/$section' });
  return <SettingsPage subAccountId={subAccountId} section={section} />;
}

const moduleRoute = createRoute({
  getParentRoute: () => subAccountRoute,
  path: '$module',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router signals not found by throwing
    if (!isModuleId(params.module)) throw notFound();
  },
  component: ModuleScreen,
});

const settingsSectionRoute = createRoute({
  getParentRoute: () => subAccountRoute,
  path: 'settings/$section',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router signals not found by throwing
    if (!isSettingsSection(params.section)) throw notFound();
    const home = settingsSection(params.section)?.home;
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router signals a redirect by throwing
    if (home) throw redirect({ href: `/s/${params.subAccountId}/${home}`, replace: true });
  },
  component: SettingsSectionScreen,
});

function ModuleSettingsScreen() {
  const { subAccountId, module, section } = useParams({ from: '/s/$subAccountId/$module/settings/$section' });
  const found = moduleSettingsSection(module, section);
  return found ? <ModuleSettingsPage subAccountId={subAccountId} section={found} /> : null;
}

const moduleSettingsRoute = createRoute({
  getParentRoute: () => subAccountRoute,
  path: '$module/settings/$section',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router signals not found by throwing
    if (!isModuleId(params.module) || !moduleSettingsSection(params.module, params.section)) throw notFound();
  },
  component: ModuleSettingsScreen,
});

const subAccountIndexRoute = createRoute({
  getParentRoute: () => subAccountRoute,
  path: '/',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router redirects by throwing
    throw redirect({ to: '/s/$subAccountId/$module', params: { subAccountId: params.subAccountId, module: 'home' } });
  },
});

const approvalsRoute = createRoute({ getParentRoute: () => subAccountRoute, path: 'approvals', component: lazyRouteComponent(() => import('./pages/approvals-page.tsx'), 'ApprovalsPage') });

const toolLinkRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/l/$link',
  beforeLoad: ({ location }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router redirects by throwing
    if (!readSession()) throw redirect({ to: '/sign-in', search: { next: location.href } });
  },
  component: lazyRouteComponent(() => import('./pages/tool-link-page.tsx'), 'ToolLinkPage'),
});

const memberSignInRoute = createRoute({ getParentRoute: () => memberRoute, path: 'sign-in', component: () => null });

const partnerOperatorRoute = createRoute({ getParentRoute: () => rootRoute, path: '/operator/partners', component: lazyRouteComponent(() => import('./partners/program.tsx'), 'PartnerOperatorPage') });
const operatorRoute = createRoute({ getParentRoute: () => rootRoute, path: '/operator', component: lazyRouteComponent(() => import('./operator/operator-page.tsx'), 'OperatorPage') });

const galleryRoute = createRoute({ getParentRoute: () => rootRoute, path: '/gallery', component: lazyRouteComponent(() => import('@mados/ui/gallery'), 'Gallery') });

const appGalleryRoutes =
  import.meta.env.DEV || import.meta.env.MODE === 'test'
    ? [createRoute({ getParentRoute: () => rootRoute, path: '/gallery/questions', component: lazyRouteComponent(() => import('./shared/questions/questions-form-gallery.tsx'), 'QuestionsFormGallery') })]
    : [];

const menuLinkRoute = createRoute({ getParentRoute: () => subAccountRoute, path: 'link/$key', component: lazyRouteComponent(() => import('./pages/menu-link-page.tsx'), 'MenuLinkPage') });

const routeTree = rootRoute.addChildren([
  indexRoute,
  signInRoute,
  signInCallbackRoute,
  signInExternalRoute,
  signBackRoute,
  passwordResetRoute,
  passwordResetOpenRoute,
  emailConfirmRoute,
  invitationOpenRoute,
  toolLinkRoute,
  operatorRoute,
  partnerOperatorRoute,
  subAccountRoute.addChildren([
    subAccountIndexRoute,
    ...account.routes,
    ...crm.routes,
    ...messaging.routes,
    ...automation.routes,
    ...money.routes,
    ...sites.routes,
    ...portal.routes,
    ...marketing.routes,
    ...ai.routes,
    approvalsRoute,
    menuLinkRoute,
    settingsSectionRoute,
    moduleSettingsRoute,
    moduleRoute,
  ]),
  ...account.rootRoutes,
  ...crm.rootRoutes,
  ...messaging.rootRoutes,
  ...automation.rootRoutes,
  ...money.rootRoutes,
  ...sites.rootRoutes,
  ...portal.rootRoutes,
  ...marketing.rootRoutes,
  ...ai.rootRoutes,
  memberRoute.addChildren([memberSignInRoute, ...memberRoutes]),
  galleryRoute,
  ...appGalleryRoutes,
]);

function searchValue(text: string): unknown {
  const value: unknown = JSON.parse(text);
  if (typeof value === 'number' && !Number.isSafeInteger(value) && /^-?\d+$/.test(text)) throw new Error('kept as text');
  return value;
}

export const router = createRouter({
  routeTree,
  defaultPreload: 'intent',
  scrollRestoration: true,
  scrollToTopSelectors: ['#main'],
  defaultErrorComponent: RouteError,
  parseSearch: parseSearchWith(searchValue),
  stringifySearch: stringifySearchWith(JSON.stringify, searchValue),
});

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}
