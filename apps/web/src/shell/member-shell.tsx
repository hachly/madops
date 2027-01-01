// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, cn, Icon, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Skeleton, TooltipProvider } from '@mados/ui';
import { Link, Outlet, useNavigate, useParams, useRouterState, useSearch } from '@tanstack/react-router';
import { ChevronDown, LogOut, MoreHorizontal } from 'lucide-react';
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ApiProvider, useToolQuery, type MemberStore } from '../api/api-context.tsx';
import { readMemberSession, writeMemberSession, type MemberSession } from '../api/member-session.ts';
import { endSession } from '../api/oidc.ts';
import { InTimeZone, useApp } from '../app-context.tsx';
import { pageTitle } from '../index.ts';
import { afterPaying, isSignInPage, MemberSignIn, PortalMark, usePortalLook } from '../member/sign-in.tsx';
import { PaidNotice, type Bought } from '../money/payments/paid-notice.tsx';
import { memberNavOf, type MemberNavItem } from '../portal/member.tsx';
import { ToastProvider } from './toasts.tsx';

const ShopFront = lazy(() => import('../portal/member/shop.tsx').then((m) => ({ default: m.ShopFront })));

function useMemberPath(slug: string): string {
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const base = `/portal/${slug}`;
  return pathname.startsWith(base) ? pathname.slice(base.length).replace(/^\//, '') : '';
}

export function MemberShell() {
  const { slug } = useParams({ from: '/portal/$slug' });
  const [session, setSession] = useState<MemberSession | null>(() => readMemberSession(slug));
  const path = useMemberPath(slug);
  const search: Record<string, unknown> = useSearch({ strict: false });
  const [signingIn, setSigningIn] = useState(false);
  const signIn = useCallback(() => setSigningIn(true), []);
  const keep = useCallback(
    (next: MemberSession | null) => {
      writeMemberSession(slug, next);
      setSession(next);
    },
    [slug],
  );

  useEffect(() => setSession(readMemberSession(slug)), [slug]);

  const tabs = useMemo(() => new BroadcastChannel(`madops.member.${slug}`), [slug]);
  useEffect(() => {
    tabs.onmessage = ({ data }: MessageEvent<{ was: string; next: MemberSession }>) => {
      if (readMemberSession(slug)?.token === data.was) keep(data.next);
    };
    return () => {
      tabs.onmessage = null;
    };
  }, [tabs, slug, keep]);
  const store = useMemo<MemberStore>(
    () => ({
      read: () => readMemberSession(slug),
      write: (next) => {
        const was = readMemberSession(slug)?.token;
        keep(next);
        if (was !== undefined) tabs.postMessage({ was, next });
        return next;
      },
      end: () => keep(null),
    }),
    [slug, keep, tabs],
  );

  return (
    <TooltipProvider delayDuration={400}>
      <ToastProvider>
        {session && !isSignInPage(path) ? (
          <ApiProvider session={session} subAccountId={null} member={store}>
            <MemberFrame
              slug={slug}
              path={path}
              onSignOut={() => {
                endSession(session);
                keep(null);
              }}
            />
          </ApiProvider>
        ) : !signingIn && (path === 'catalogue' || (path === 'bookings' && 'shop' in search)) ? (
          <Suspense fallback={null}>
            <ShopFront slug={slug} onSignIn={signIn} />
          </Suspense>
        ) : (
          <MemberSignIn slug={slug} onSignedIn={keep} />
        )}
      </ToastProvider>
    </TooltipProvider>
  );
}

function NavLink({ slug, item, current, compact }: { slug: string; item: MemberNavItem; current: boolean; compact: boolean }) {
  const { t } = useApp();
  const href = item.path ? `/portal/${slug}/${item.path}` : `/portal/${slug}`;
  return (
    <Link
      to={href}
      aria-current={current ? 'page' : undefined}
      activeOptions={{ exact: item.path === '' }}
      data-member-nav={item.id}
      className={cn(
        compact
          ? 'flex min-w-0 flex-1 flex-col items-center justify-center gap-0.5 py-1.5 text-caption text-text-muted aria-[current=page]:text-text-accent'
          : 'flex h-control items-center gap-2 rounded-md px-3 text-body text-text-secondary hover:bg-hover hover:text-text aria-[current=page]:bg-selected aria-[current=page]:font-medium aria-[current=page]:text-text',
      )}
    >
      <Icon icon={item.icon} size={compact ? 'md' : 'sm'} />
      <span className="max-w-full truncate">{t(item.label)}</span>
    </Link>
  );
}

const NAV_GAP = 4;

function MemberFrame({ slug, path, onSignOut }: { slug: string; path: string; onSignOut: () => void }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const home = useToolQuery('memberships.portal.home', {});
  const zone = useToolQuery('memberships.portal.profile.get', {}).data?.timeZone;
  const look = usePortalLook();
  const name = home.data?.portal.name ?? look?.name;
  const search: Record<string, unknown> = useSearch({ strict: false });
  const paid = path === '' && typeof search['paid'] === 'string' ? search['paid'] : null;
  const [landed, setLanded] = useState<{ path: string; bought: Bought } | null>(null);
  const refreshHome = home.refresh;
  useEffect(() => {
    if (paid === null) return;
    let live = true;
    void afterPaying(slug, paid).then(async ({ next, bought: found }) => {
      if (!live) return;
      if (found) setLanded({ path: next?.slice(`/portal/${slug}/`.length) ?? '', bought: found });
      await refreshHome();
      if (next !== null) await navigate({ href: next, replace: true });
    });
    return () => {
      live = false;
    };
  }, [paid, slug, navigate, refreshHome]);
  const affiliate = (useToolQuery('affiliates.portal.get', {}).data?.affiliates.length ?? 0) > 0;
  const shown = memberNavOf(home.data, affiliate);
  const current = shown.find((item) => (item.path === '' ? path === '' : path === item.path || path.startsWith(`${item.path}/`)))?.id ?? null;
  const bar = shown.length > 5 ? shown.slice(0, 4) : shown;
  const more = shown.length > 5 ? shown.slice(4) : [];

  const nav = useRef<HTMLElement>(null);
  const [fit, setFit] = useState(shown.length);
  const across = shown.map((item) => t(item.label)).join('|');
  useLayoutEffect(() => {
    const row = nav.current;
    if (!row) return;
    const measure = () => {
      let used = -NAV_GAP;
      const ends = [...row.children].map((el) => (used += NAV_GAP + (el as HTMLElement).offsetWidth));
      const room = row.clientWidth - 2 * NAV_GAP;
      const more = row.nextElementSibling instanceof HTMLElement && row.nextElementSibling.dataset['more'] !== undefined ? row.nextElementSibling.offsetWidth : 0;
      setFit(used <= room + more ? ends.length : ends.filter((end) => end <= room).length);
    };
    measure();
    const observer = new ResizeObserver(measure);
    for (const el of [row, ...row.children]) observer.observe(el);
    return () => observer.disconnect();
  }, [across]);

  useEffect(() => {
    if (name === undefined) return;
    const item = shown.find((i) => i.id === current);
    document.title = pageTitle(item ? t(item.label) : '', name);
  }, [current, name, t, shown]);

  const signOut = () => {
    onSignOut();
    void navigate({ to: '/portal/$slug/sign-in', params: { slug } });
  };

  const menuItem = (item: MemberNavItem) => (
    <MenuItem key={item.id} onSelect={() => void navigate({ href: `/portal/${slug}/${item.path}` })}>
      <Icon icon={item.icon} size="sm" />
      {t(item.label)}
    </MenuItem>
  );

  return (
    <div className="flex min-h-dvh flex-col bg-bg text-text" data-testid="member-shell">
      <header className="sticky top-0 z-30 flex h-top-bar shrink-0 items-center gap-3 border-b border-border bg-bg px-4 md:px-6">
        <Link to="/portal/$slug" params={{ slug }} className="flex min-w-0 max-w-1/2 shrink-0 items-center gap-2" data-testid="member-portal-name">
          {name === undefined ? <Skeleton className="h-5 w-24" /> : <PortalMark name={name} logoUrl={look?.logoUrl ?? null} />}
        </Link>
        <nav ref={nav} aria-label={t('member.nav')} className="ms-3 hidden min-w-0 items-center gap-1 overflow-hidden p-1 md:flex">
          {shown.map((item, i) => (
            <span key={item.id} className={cn('shrink-0', i >= fit && 'invisible')}>
              <NavLink slug={slug} item={item} current={item.id === current} compact={false} />
            </span>
          ))}
        </nav>
        {fit < shown.length ? (
          <Menu>
            <MenuTrigger asChild>
              <Button variant="ghost" className="hidden shrink-0 md:inline-flex" data-more="" data-testid="member-nav-more">
                {t('member.more')}
                <Icon icon={ChevronDown} size="xs" />
              </Button>
            </MenuTrigger>
            <MenuContent align="end">{shown.slice(fit).map(menuItem)}</MenuContent>
          </Menu>
        ) : null}
        <Menu>
          <MenuTrigger asChild>
            <Button variant="ghost" size="icon" className="ms-auto" aria-label={t('member.account')} data-testid="member-menu">
              <Avatar name={home.data?.member.name ?? t('member.you')} size={22} />
            </Button>
          </MenuTrigger>
          <MenuContent>
            <MenuLabel>{home.data?.member.name ?? t('member.you')}</MenuLabel>
            <MenuSeparator />
            <MenuItem onSelect={signOut} data-testid="member-sign-out">
              <Icon icon={LogOut} size="sm" />
              {t('member.signOut')}
            </MenuItem>
          </MenuContent>
        </Menu>
      </header>
      <main id="main" className="mx-auto w-full max-w-5xl flex-1 px-4 py-4 pb-20 md:px-6 md:py-6 md:pb-6">
        <InTimeZone zone={zone}>
          {landed?.path === path ? (
            <div className="mb-4">
              <PaidNotice page={landed.bought} away />
            </div>
          ) : null}
          <Outlet />
        </InTimeZone>
      </main>
      <nav aria-label={t('member.nav')} className="fixed inset-x-0 bottom-0 z-30 flex border-t border-border bg-surface md:hidden" data-testid="member-bar">
        {bar.map((item) => (
          <NavLink key={item.id} slug={slug} item={item} current={item.id === current} compact />
        ))}
        {more.length ? (
          <Menu>
            <MenuTrigger asChild>
              <button type="button" className="flex min-w-0 flex-1 flex-col items-center justify-center gap-0.5 py-1.5 text-caption text-text-muted" data-testid="member-bar-more">
                <Icon icon={MoreHorizontal} />
                {t('member.more')}
              </button>
            </MenuTrigger>
            <MenuContent align="end" side="top">
              {more.map(menuItem)}
            </MenuContent>
          </Menu>
        ) : null}
      </nav>
    </div>
  );
}
