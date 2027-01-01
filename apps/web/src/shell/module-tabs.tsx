// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, Menu, MenuContent, MenuItem, MenuTrigger, cn } from '@mados/ui';
import { useRouterState } from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { useContext, useLayoutEffect, useRef, useState, type ComponentProps, type ReactNode } from 'react';
import { AppLink } from '../account/parts.tsx';
import { useApp } from '../app-context.tsx';
import { areaCommands } from '../areas/index.ts';
import { useShownCommands } from '../areas/shown-sections.tsx';
import { usePrepareOnIntent } from '../routes/intent.ts';
import { loadScreen } from '../routes/screens.ts';
import { tabIntent } from '../routes/tabs.ts';
import type { ModuleId } from '../menu.ts';
import { coverOf, matchOf } from './menu-pages.ts';
import { useParkedPage } from './parked.tsx';
import { TopBarRow } from './top-bar.tsx';

interface Page {
  id: string;
  label: string;
  path: string;
  covers?: readonly string[] | undefined;
}

interface Tab extends Page {
  pages: Page[];
}

const GAP = 16;
const MORE_STYLE = 'gap-0.5 px-2 pb-2 text-body-medium whitespace-nowrap';

const directTabs = new Map(['calendars/settings', 'opportunities', 'opportunities/pipelines'].map((page) => [page, () => loadScreen(page)]));

function TabLink({ path, subAccountId, ...props }: Omit<ComponentProps<typeof AppLink>, 'href'> & { path: string; subAccountId: string }) {
  const [page = '', search] = path.split('?');
  const intent = usePrepareOnIntent(directTabs.get(page) ?? (search ? tabIntent(page, search) ?? null : null));
  return <AppLink href={`/s/${subAccountId}/${path}`} {...intent} {...props} />;
}

export function ModuleTabs({ subAccountId, module, title, lead }: { subAccountId: string; module: ModuleId | null; title: string; lead?: ReactNode }) {
  const { t } = useApp();
  const parked = useParkedPage();
  const { pathname, searchStr } = useRouterState({ select: (s) => ({ pathname: s.location.pathname, searchStr: s.location.searchStr }) });
  const here = pathname.split('/').slice(3).join('/');
  const search = new URLSearchParams(searchStr);

  const { shown: commands, probe } = useShownCommands(module ? areaCommands.filter((c) => !c.searchOnly && (c.path.split(/[/?]/)[0] === module || c.tabOf === module)) : []);
  const own = commands.find((c) => c.path === module);
  const tabs: Tab[] = module && (own || !areaCommands.some((c) => c.path === module)) ? [{ id: module, label: own ? t(own.label) : title, path: module, pages: [] }] : [];
  for (const c of commands) {
    if (c.path === module || c.under) continue;
    tabs.push({ id: c.id, label: t(c.label), path: c.path, covers: c.covers, pages: [] });
  }
  for (const c of commands) {
    if (c.path === module || !c.under) continue;
    const parent = tabs.find((tab) => tab.id === c.under || (tab.path === module && (c.under === module || c.under === own?.id)));
    const page = { id: c.id, label: t(c.label), path: c.path, covers: c.covers };
    if (parent) parent.pages.push(page);
    else tabs.push({ ...page, pages: [] });
  }

  let best: { tab: Tab; page: Page; score: number } | null = null;
  for (const tab of tabs) {
    for (const page of [tab, ...tab.pages]) {
      const score = matchOf(page.path, here, search);
      if (score > (best?.score ?? -1)) best = { tab, page, score };
    }
  }
  if (!best) {
    for (const tab of tabs) {
      for (const page of [tab, ...tab.pages]) {
        const score = coverOf(page, here, search);
        if (score > (best?.score ?? -1)) best = { tab, page, score };
      }
    }
  }
  const currentTab = best?.tab.id ?? module;
  const currentPage = best?.page.id ?? module;
  const unfinished = (id: string) => parked(`p.${id}`) && id !== currentTab && id !== currentPage;
  for (const tab of tabs) tab.pages = tab.pages.filter((p) => !unfinished(p.id));
  tabs.splice(0, tabs.length, ...tabs.filter((tab) => !unfinished(tab.id)));

  const topBar = useContext(TopBarRow);
  const rootRef = useRef<HTMLDivElement>(null);
  const navRef = useRef<HTMLElement>(null);
  const sizerRef = useRef<HTMLDivElement>(null);
  const [fit, setFit] = useState(tabs.length);
  const [stacked, setStacked] = useState(false);
  const besideOffset = useRef<number | null>(null);
  const key = tabs.map((tab) => tab.id + tab.label).join('|');
  useLayoutEffect(() => {
    setStacked(false);
    besideOffset.current = null;
  }, [key]);
  useLayoutEffect(() => {
    topBar?.stack(stacked);
  }, [topBar, stacked]);
  useLayoutEffect(() => () => topBar?.stack(false), [topBar]);
  useLayoutEffect(() => {
    const nav = navRef.current;
    const sizer = sizerRef.current;
    const outer = topBar?.row.current ?? rootRef.current;
    if (!nav || !sizer || !outer) return;
    const measure = () => {
      const widths = [...sizer.children].map((el) => (el as HTMLElement).offsetWidth);
      const moreWidth = widths.pop();
      if (moreWidth === undefined) return;
      const room = nav.clientWidth;
      const all = widths.reduce((sum, w) => sum + w, 0) + GAP * Math.max(0, widths.length - 1);
      if (!stacked) {
        if (all <= room) return setFit(widths.length);
        besideOffset.current = outer.clientWidth - room;
        return setStacked(true);
      }
      if (besideOffset.current !== null && all <= outer.clientWidth - besideOffset.current) return setStacked(false);
      if (all <= room) return setFit(widths.length);
      let used = moreWidth;
      let count = 0;
      for (const w of widths) {
        if (used + GAP + w > room) break;
        used += GAP + w;
        count++;
      }
      setFit(Math.max(1, count));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(nav);
    observer.observe(sizer);
    return () => observer.disconnect();
  }, [key, stacked, topBar]);

  const moreLabel = (
    <>
      {t('shell.tabs.more')}
      <Icon icon={ChevronDown} size="xs" />
    </>
  );
  const shown = tabs.slice(0, fit);
  const more = tabs.slice(fit);
  const tabLook = (current: boolean) => cn('flex shrink-0 items-end border-b-2 transition-colors pointer-coarse:min-h-control', current ? 'border-text text-text' : 'border-transparent text-text-secondary hover:text-text');
  const pageItem = (page: Page, indent = false) => (
    <MenuItem key={page.id} asChild>
      <TabLink subAccountId={subAccountId} path={page.path} aria-current={page.id === currentPage ? 'page' : undefined} className={cn(indent && 'ps-5', page.id === currentPage && 'text-text-accent')} data-testid={`module-page-${page.id}`}>
        {page.label}
      </TabLink>
    </MenuItem>
  );

  return (
    <div
      ref={rootRef}
      className={cn(
        'flex h-full shrink-0 px-2 md:px-4',
        tabs.length <= 1 ? 'h-module-header items-end gap-5' : stacked ? 'flex-col' : 'flex-col sm:h-module-header sm:flex-row sm:items-end sm:gap-5',
      )}
      data-testid="module-header"
      data-stacked={stacked ? '' : undefined}
    >
      <div className={cn('flex min-w-0 items-center gap-1', tabs.length <= 1 ? 'pb-3' : stacked ? 'pt-2 sm:h-top-bar sm:pt-0' : 'pt-2 sm:pt-0 sm:pb-3')}>
        {lead ?? <h1 className="truncate text-heading text-text">{title}</h1>}
      </div>
      {probe}
      {tabs.length > 1 ? (
        <nav ref={navRef} aria-label={title} className={cn('relative -mb-px flex min-w-0 items-end gap-4 overflow-hidden', !stacked && 'flex-1')}>
          <div ref={sizerRef} aria-hidden inert className="invisible absolute start-0 top-0 flex gap-4 whitespace-nowrap">
            {tabs.map((tab) => (
              <span key={tab.id} className="flex shrink-0 items-center px-2 pb-2 text-body-medium">
                {tab.label}
                {tab.pages.length ? <span className="ms-0.5 inline-block size-4 pointer-coarse:min-w-control" /> : null}
              </span>
            ))}
            <span className={cn(tabLook(false), MORE_STYLE)}>{moreLabel}</span>
          </div>
          {shown.map((tab) => (
            <div key={tab.id} className={tabLook(tab.id === currentTab)} data-testid={`module-tab-${tab.id}`}>
              <TabLink subAccountId={subAccountId} path={tab.path} aria-current={tab.id === currentTab ? 'page' : undefined} className={cn('px-2 pb-2 text-body-medium whitespace-nowrap pointer-coarse:inline-flex pointer-coarse:min-h-control pointer-coarse:items-end', tab.pages.length && 'pe-0.5')}>
                {tab.label}
              </TabLink>
              {tab.pages.length ? (
                <Menu>
                  <MenuTrigger asChild>
                    <button type="button" aria-label={t('shell.tabs.pages', { name: tab.label })} className="pe-1.5 pb-2 pointer-coarse:inline-flex pointer-coarse:min-h-control pointer-coarse:min-w-control pointer-coarse:items-end pointer-coarse:justify-center pointer-coarse:pe-0" data-testid={`module-tab-menu-${tab.id}`}>
                      <Icon icon={ChevronDown} size="xs" />
                    </button>
                  </MenuTrigger>
                  <MenuContent align="start">{[tab, ...tab.pages].map((page) => pageItem(page))}</MenuContent>
                </Menu>
              ) : null}
            </div>
          ))}
          {more.length ? (
            <Menu>
              <MenuTrigger asChild>
                <button type="button" className={cn(tabLook(more.some((tab) => tab.id === currentTab)), MORE_STYLE)} data-testid="module-tab-more">
                  {moreLabel}
                </button>
              </MenuTrigger>
              <MenuContent align="end">{more.flatMap((tab) => [pageItem(tab), ...tab.pages.map((page) => pageItem(page, true))])}</MenuContent>
            </Menu>
          ) : null}
        </nav>
      ) : null}
    </div>
  );
}
