// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createRootRoute, createRoute, lazyRouteComponent, Outlet, redirect, useNavigate, useRouterState } from '@tanstack/react-router';
import { useEffect, useLayoutEffect, useRef } from 'react';
import { useSession } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { loadShell } from './screens.ts';
import { preparePage } from '../api/route-reads.ts';
import { readSession } from '../api/session.ts';
import { PREVIEW_SUB_ACCOUNT } from '../menu.ts';
import { NotFound } from '../pages/not-found.tsx';
import { isPublicPath } from '../preferences.ts';
import { HostBrandLook } from '../shell/brand-look.tsx';
import { LostConnection } from '../shell/lost-connection.tsx';

function FollowSessionEnd() {
  const { session } = useSession();
  const navigate = useNavigate();
  const had = useRef(session !== null);
  useEffect(() => {
    const was = had.current;
    had.current = session !== null;
    if (!was || session !== null) return;
    const { pathname, search, hash } = window.location;
    const signedInScreen = (pathname.startsWith('/s/') && !pathname.startsWith(`/s/${PREVIEW_SUB_ACCOUNT}`)) || pathname.startsWith('/agency') || pathname.startsWith('/l/');
    if (signedInScreen) void navigate({ to: '/sign-in', search: { next: `${pathname}${search}${hash}` } });
  }, [session, navigate]);
  return null;
}

function FollowPage() {
  const { setPathname } = useApp();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  useEffect(() => setPathname(pathname), [pathname, setPathname]);
  return null;
}

function KeepAppUntranslated() {
  const signedIn = useSession().session !== null;
  const app = useRouterState({
    select: ({ location: { pathname }, matches }) => !isPublicPath(pathname) || (signedIn && (pathname === '/handover' || matches.length === 1)),
  });
  useLayoutEffect(() => {
    if (app) document.documentElement.setAttribute('translate', 'no');
    else document.documentElement.removeAttribute('translate');
  }, [app]);
  return null;
}

function Root() {
  return (
    <>
      <FollowPage />
      <KeepAppUntranslated />
      <FollowSessionEnd />
      <HostBrandLook>
        <Outlet />
        <LostConnection />
      </HostBrandLook>
    </>
  );
}

export const rootRoute = createRootRoute({ component: Root, notFoundComponent: NotFound });

export const subAccountRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/s/$subAccountId',
  beforeLoad: ({ params, location, preload }) => {
    if (params.subAccountId === PREVIEW_SUB_ACCOUNT) return;
    const session = readSession();
    // eslint-disable-next-line @typescript-eslint/only-throw-error
    if (!session) throw redirect({ to: '/sign-in', search: { next: location.href } });
    if (!preload) preparePage(session, location.pathname, location.searchStr);
  },
  component: lazyRouteComponent(loadShell, 'AppShell'),
});

export const memberRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/portal/$slug',
  component: lazyRouteComponent(() => import('../shell/member-shell.tsx'), 'MemberShell'),
});

declare module '@tanstack/react-router' {
  interface StaticDataRouteOption {
    focus?: boolean;
  }
}
