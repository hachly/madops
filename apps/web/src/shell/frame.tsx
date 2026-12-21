// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BrandLogo, BrandMark, Button, FramePages, FrameTitle, Icon, Kbd, MenuCollapsed, Sheet, SheetContent, Tooltip, chosenAccent, cn } from '@mados/ui';
import { useLocation, useRouter, useRouterState } from '@tanstack/react-router';
import { ChevronLeft, Search } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from 'react';
import { useSession } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useKeyboard } from './keyboard.ts';

interface SetupVisit {
  dashboardIndex: number;
  taskPath: string;
  followupPath?: string;
}

declare module '@tanstack/react-router' {
  interface HistoryState {
    onboardingStep?: string;
    fromOnboardingHelp?: SetupVisit;
    backTo?: { href: string; label: string };
  }
}

function BackToSetup() {
  const { t } = useApp();
  const router = useRouter();
  const location = useLocation();
  const previous = useRef<SetupVisit | undefined>(undefined);
  const entry = location.state.fromOnboardingHelp;
  const candidate = entry ?? previous.current;
  const sectionPicker = candidate?.followupPath?.slice(0, candidate.followupPath.lastIndexOf('/'));
  const visit = candidate && location.state.__TSR_index > candidate.dashboardIndex &&
    (location.pathname === sectionPicker || [candidate.taskPath, candidate.followupPath].some((path) =>
      path && (location.pathname === path || location.pathname.startsWith(path + '/')))) ? candidate : undefined;
  useEffect(() => {
    previous.current = visit;
    if (visit && !entry) {
      void router.navigate({ href: location.href, replace: true, resetScroll: false, state: (prev) => ({ ...prev, fromOnboardingHelp: visit }) });
    }
  }, [entry, location.href, router, visit]);
  return visit ? (
    <div className="px-4 pt-3 md:px-6">
      <Button size="sm" variant="ghost" onClick={() => router.history.go(visit.dashboardIndex - location.state.__TSR_index)}>
        <Icon icon={ChevronLeft} size="sm" />{t('onboarding.help.back')}
      </Button>
    </div>
  ) : null;
}

const NO_PAGES: readonly string[] = [];

export const WIDE_MENU = '(min-width: 768px)';

export function useWideMenu(): boolean {
  return useSyncExternalStore(
    (changed) => {
      const query = window.matchMedia(WIDE_MENU);
      query.addEventListener('change', changed);
      return () => query.removeEventListener('change', changed);
    },
    () => window.matchMedia(WIDE_MENU).matches,
  );
}

export function MenuHead() {
  const { brand } = useApp();
  const { session } = useSession();
  const name = brand.adopted ? brand.name : (session?.brand?.name ?? session?.account?.name ?? brand.name);
  return (
    <div className="flex h-14 shrink-0 items-center gap-2 px-4 group-data-collapsed/menu:justify-center group-data-collapsed/menu:px-0">
      {brand.adopted && brand.logoUrl ? (
        <span data-slot="brand-mark" className="flex min-w-0 items-center">
          <BrandLogo name={name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl ?? undefined} className="h-9 min-w-0 max-w-full object-contain object-left group-data-collapsed/menu:max-w-8" />
        </span>
      ) : (
        <>
          <BrandMark name={name} />
          <span className="truncate text-product-name text-text group-data-collapsed/menu:sr-only">{name}</span>
        </>
      )}
    </div>
  );
}

export function MenuSearch({ onSearch, shortcut, apple }: { onSearch: () => void; shortcut: string; apple: boolean }) {
  const { t } = useApp();
  return (
    <div className="px-2 pb-2">
      <button
        type="button"
        onClick={onSearch}
        aria-keyshortcuts={apple ? 'Meta+K' : 'Control+K'}
        aria-label={t('shell.search.button')}
        className="flex h-nav-item w-full items-center gap-2 rounded-mark px-2 text-body-medium text-text-secondary transition-colors hover:bg-sidebar-control hover:text-text group-data-collapsed/menu:justify-center group-data-collapsed/menu:px-0"
        data-testid="menu-search"
      >
        <Icon icon={Search} size="sm" className="shrink-0" />
        <span className="flex-1 truncate text-start group-data-collapsed/menu:sr-only">{t('shell.search.button')}</span>
        <Kbd className="group-data-collapsed/menu:hidden">{shortcut}</Kbd>
      </button>
    </div>
  );
}

export interface MenuToggle {
  collapsed: boolean;
  toggle: () => void;
}

export function useFrameMenu(collapsed: boolean, setCollapsed: (collapsed: boolean) => void) {
  const [drawer, setDrawer] = useState(false);
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  useEffect(() => setDrawer(false), [pathname]);
  const toggle = useCallback(() => {
    if (window.matchMedia(WIDE_MENU).matches) setCollapsed(!collapsed);
    else setDrawer((open) => !open);
  }, [collapsed, setCollapsed]);
  return { collapsed, drawer, setDrawer, toggle };
}

export interface ShellFrameProps {
  menu: ReactNode;
  menuTop?: ReactNode;
  menuLabel: string;
  topBar: ReactNode;
  frameTitle?: string | null;
  framePages?: readonly string[];
  panel?: ReactNode;
  children: ReactNode;
  state: ReturnType<typeof useFrameMenu>;
  testId?: string;
}

export function ShellFrame({ menu, menuTop, menuLabel, topBar, frameTitle = null, framePages = NO_PAGES, panel, children, state, testId }: ShellFrameProps) {
  const { t, brand } = useApp();
  const steel = !chosenAccent(brand.colours);
  useLayoutEffect(() => {
    document.body.classList.toggle('palette-steel', steel);
    return () => document.body.classList.remove('palette-steel');
  }, [steel]);
  const toggleLabel = state.collapsed ? t('shell.menu.expand') : t('shell.menu.collapse');
  const keyboard = useKeyboard();
  useEffect(() => {
    if (!keyboard.open) return;
    const frame = window.requestAnimationFrame(() => {
      const typed = document.activeElement;
      if (typed instanceof HTMLElement) typed.scrollIntoView({ block: 'nearest' });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [keyboard.open, keyboard.visible]);
  return (
    <div
      className={cn('flex overflow-hidden bg-bg text-text', keyboard.visible === null ? 'h-dvh' : 'h-(--frame-height)')}
      style={{ '--frame-height': keyboard.visible === null ? undefined : `${String(keyboard.visible)}px` } as CSSProperties}
      data-testid={testId}
    >
      <a
        href="#main"
        className="sr-only focus-visible:not-sr-only focus-visible:fixed focus-visible:start-2 focus-visible:top-2 focus-visible:z-50 focus-visible:rounded-md focus-visible:bg-surface focus-visible:px-3 focus-visible:py-2 focus-visible:text-body focus-visible:text-text"
        onClick={(event) => {
          event.preventDefault();
          document.getElementById('main')?.focus();
        }}
        data-testid="skip-to-main"
      >
        {t('shell.skipToMain')}
      </a>
      <aside
        data-menu
        data-collapsed={state.collapsed ? '' : undefined}
        className={cn('group/menu relative z-20 hidden shrink-0 flex-col bg-sidebar text-text md:flex', state.collapsed ? 'w-sidebar-collapsed' : 'w-sidebar')}
      >
        <MenuCollapsed.Provider value={state.collapsed}>
          <MenuHead />
          {menuTop}
          {menu}
        </MenuCollapsed.Provider>
        <Tooltip label={toggleLabel} side="right">
          <button
            type="button"
            aria-label={toggleLabel}
            aria-expanded={!state.collapsed}
            onClick={state.toggle}
            className="tap-area absolute -end-2.5 bottom-5 inline-flex size-5 items-center justify-center rounded-full border border-border bg-surface text-text-muted shadow-xs transition-colors hover:text-text"
            data-testid="menu-collapse"
          >
            <Icon icon={ChevronLeft} size="xs" strong className={cn('rtl:-scale-x-100', state.collapsed && 'rotate-180')} />
          </button>
        </Tooltip>
      </aside>
      <Sheet open={state.drawer} onOpenChange={state.setDrawer}>
        <SheetContent side="start" title={menuLabel} hideHeader closeLabel={t('shell.close')} className="group/menu w-sidebar gap-0 border-0 p-0 text-text" data-menu data-testid="menu-drawer">
          <MenuHead />
          {menuTop}
          {menu}
        </SheetContent>
      </Sheet>
      <div className="flex min-w-0 flex-1 flex-col overflow-hidden bg-surface md:my-2 md:me-2 md:rounded-xl md:border md:border-border">
        <div className={cn('contents', keyboard.open && 'max-md:hidden')}>{topBar}</div>
        <main id="main" tabIndex={-1} data-scroll-restoration-id="main" className="min-h-0 flex-1 overflow-y-auto outline-none contain-paint">
          <BackToSetup />
          <FrameTitle.Provider value={frameTitle}>
            <FramePages.Provider value={framePages}>{children}</FramePages.Provider>
          </FrameTitle.Provider>
        </main>
      </div>
      {panel}
    </div>
  );
}
