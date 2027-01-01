// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn, EmptyState, FramePages, Icon, Input, NavItem, NavItemBody, PageHeader, Skeleton, fold } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ChevronLeft, ChevronRight, LogIn, Search, SearchX, type LucideIcon } from 'lucide-react';
import { Suspense, useContext, useState, type ReactElement, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useOfferedApps } from '../account/offered-apps.tsx';
import { useOptionalApi, useSession } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import { useApp } from '../app-context.tsx';
import { clientSettingsSections, SETTINGS_PAGES, settingsPageOf, settingsTabsOf } from '../areas/index.ts';
import { useShownSections } from '../areas/shown-sections.tsx';
import { SETTINGS_GROUPS, settingsSectionText } from '../areas/types.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { moduleText } from '../menu.ts';
import { useWideMenu } from '../shell/frame.tsx';
import { useParkedPage } from '../shell/parked.tsx';
import { AccountScope, useAccountStaff } from '../shell/scope.tsx';
import { useSettingsMenuSlot } from '../shell/slots.tsx';

export function isSettingsSection(value: string): boolean {
  return clientSettingsSections.some((s) => s.id === value);
}

export { settingsSectionText };

export interface SettingsList<S> {
  search: string;
  setSearch: (value: string) => void;
  query: string;
  shown: readonly S[];
  toggled: readonly string[];
  toggle: (group: string) => void;
}

function keptGroups(key: string): string[] {
  try {
    const kept: unknown = JSON.parse(window.sessionStorage.getItem(key) ?? '[]');
    return Array.isArray(kept) ? kept.filter((g): g is string => typeof g === 'string') : [];
  } catch {
    return [];
  }
}

export function useSettingsList<S extends { id: string }>(sections: readonly S[], remember?: string, searched: readonly S[] = sections): SettingsList<S> {
  const { t } = useApp();
  const [search, setSearch] = useState('');
  const [toggled, setToggled] = useState<string[]>(() => (remember === undefined ? [] : keptGroups(remember)));
  const query = fold(search.trim());
  const shown = (query ? searched : sections).filter((s) => {
    if (!query) return true;
    const words = [settingsSectionText(s.id).name, settingsSectionText(s.id).keywords].map((key) => fold(t(key))).join(' ');
    return query.split(/\s+/).every((word) => words.includes(word));
  });
  const toggle = (group: string) => {
    const next = toggled.includes(group) ? toggled.filter((g) => g !== group) : [...toggled, group];
    setToggled(next);
    if (remember === undefined) return;
    try {
      window.sessionStorage.setItem(remember, JSON.stringify(next));
    } catch {
    }
  };
  return { search, setSearch, query, shown, toggled, toggle };
}

export function SettingsPage({ subAccountId, section }: { subAccountId: string; section?: string }) {
  const { t } = useApp();
  const api = useOptionalApi();
  const { shown: mine, sections, probe: mayProbe } = useShownSections();
  const { offers, probe: offerProbe } = useOfferedApps(api !== null);
  const allowed = mine.filter((s) => s.id === section || offers(s.id));
  const list = useSettingsList(
    allowed.filter((s) => s.home === undefined),
    undefined,
    allowed,
  );
  const { shown, query } = list;
  const open = sections.find(s => s.id === (section ?? 'preferences')) ?? sections[0];
  const picked = section !== undefined;
  const slot = useSettingsMenuSlot();
  const wide = useWideMenu();
  const parked = useParkedPage();
  const inMenu = wide && slot !== null;
  const outer = useContext(FramePages);
  if (!open) return null;
  const Body = open.component;
  const tabs = settingsTabsOf(open.id).flatMap((id) => allowed.find((s) => s.id === id && s.home === undefined && (id === open.id || !parked(`s.${id}`))) ?? []);
  const pages = {
    of: settingsPageOf,
    tabs: settingsTabsOf,
    head: (page: string) => {
      const head = sections.find((s) => s.id === page);
      if (!head) return null;
      const label = SETTINGS_PAGES[page]?.label;
      return { label: t(label ?? settingsSectionText(page).name), group: head.group, icon: head.icon };
    },
  };

  const nav = (
    <SettingsNav
      list={list}
      groups={SETTINGS_GROUPS}
      groupLabel={(group) => t(`settings.group.${group}` as MessageKey)}
      open={open}
      inMenu={inMenu}
      picked={picked}
      pages={pages}
      link={(s, body) => (
        <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: s.id }} data-testid={`settings-nav-${s.id}`}>
          {body}
        </Link>
      )}
    />
  );

  return (
    <div className="flex min-h-full flex-col md:h-full" data-testid="module-settings">
      {inMenu ? (
        <h2 className="sr-only">{t(settingsSectionText(open.id).name)}</h2>
      ) : (
        <PageHeader className={cn(picked && 'max-md:sr-only')} title={t(moduleText('settings').name)} />
      )}
      {mayProbe}
      {offerProbe}
      <div className="flex min-h-0 flex-1">
        {inMenu ? createPortal(nav, slot) : nav}
        <div key={open.id} className={cn('min-w-0 flex-1 px-4 pt-4 pb-10 md:block md:overflow-y-auto md:px-6 md:pt-6', picked ? 'block' : 'hidden')} data-testid={`settings-section-${open.id}`}>
          <BackToSettings subAccountId={subAccountId} />
          {tabs.length > 1 && !query ? <SettingsTabs subAccountId={subAccountId} open={open.id} tabs={tabs} /> : null}
          {ACCOUNT_TWINS.has(open.id) && api ? (
            <AccountScope>
              <AccountTwin section={open.id} />
            </AccountScope>
          ) : null}
          {open.needsApi && !api ? (
            <EmptyState icon={LogIn} title={t('settings.signInTitle')} />
          ) : shown.length === 0 && query ? (
            <EmptyState icon={SearchX} title={t('settings.searchEmpty')} />
          ) : (
            <Suspense
              fallback={
                <div className="flex flex-col gap-6" aria-busy="true">
                  <div className="flex flex-col gap-2">
                    <Skeleton className="h-8 w-64" />
                    <Skeleton className="h-4 w-96 max-w-full" />
                  </div>
                  <Skeleton className="h-64 w-full rounded-lg" />
                </div>
              }
            >
              <FramePages.Provider value={tabs.length > 1 && !query ? [...outer, ...tabs.map((s) => t(settingsSectionText(s.id).name))] : outer}>
                <Body />
              </FramePages.Provider>
            </Suspense>
          )}
        </div>
      </div>
    </div>
  );
}

export interface SettingsPages<G extends string> {
  of: (id: string) => string;
  tabs: (page: string) => readonly string[];
  head: (page: string) => { label: string; group: G; icon: LucideIcon } | null;
}

export function SettingsNav<G extends string, S extends { id: string; icon: LucideIcon; group: G }>({
  list,
  groups,
  groupLabel,
  open,
  inMenu,
  picked,
  link,
  pages,
  startOpen = false,
  loading = false,
  testId = 'settings',
}: {
  list: SettingsList<S>;
  groups: readonly G[];
  groupLabel: (group: G) => string;
  open: S;
  inMenu: boolean;
  picked: boolean;
  link: (section: S, body: ReactNode) => ReactElement;
  pages?: SettingsPages<G>;
  startOpen?: boolean;
  loading?: boolean;
  testId?: string;
}) {
  const { t } = useApp();
  const parked = useParkedPage();
  const listed = list.shown.filter((s) => s.id === open.id || !parked(`s.${s.id}`));
  const entries: { section: S; page: string; label: string; group: G; icon: LucideIcon }[] = [];
  if (pages && !list.query) {
    for (const s of listed) {
      const page = pages.of(s.id);
      if (entries.some((e) => e.page === page)) continue;
      const first = pages.tabs(page).flatMap((id) => listed.find((x) => x.id === id) ?? [])[0] ?? s;
      const head = pages.head(page);
      entries.push({ section: first, page, label: head?.label ?? t(settingsSectionText(first.id).name), group: head?.group ?? first.group, icon: head?.icon ?? first.icon });
    }
  } else {
    for (const s of listed) entries.push({ section: s, page: s.id, label: t(settingsSectionText(s.id).name), group: s.group, icon: s.icon });
  }
  const openPage = pages && !list.query ? pages.of(open.id) : open.id;
  const openGroup = entries.find((e) => e.page === openPage)?.group ?? open.group;
  return (
    <nav
      className={cn(
        inMenu ? 'scrollbar-quiet flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto px-2 pt-2 pb-3' : 'w-full shrink-0 flex-col gap-2 p-3 md:flex md:w-64 md:overflow-y-auto md:border-e md:border-border',
        !inMenu && (picked ? 'hidden' : 'flex'),
      )}
      aria-label={t('settings.nav')}
    >
      <div className="relative">
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
        <Input
          type="search"
          className="ps-8"
          aria-label={t('settings.search')}
          placeholder={t('settings.search')}
          value={list.search}
          onChange={(e) => list.setSearch(e.target.value)}
          data-testid={`${testId}-search`}
        />
      </div>
      {groups.map((group) => {
        const items = entries.filter((e) => e.group === group);
        if (items.length === 0) return null;
        const expanded = Boolean(list.query) || (startOpen ? !list.toggled.includes(group) : group === openGroup || list.toggled.includes(group));
        const label = groupLabel(group);
        return (
          <div key={group} role="group" aria-label={label} className="flex flex-col gap-px">
            <button
              type="button"
              aria-expanded={expanded}
              onClick={() => list.toggle(group)}
              className="flex h-control items-center gap-2 rounded-sm px-2 text-start text-caption-medium text-text-muted hover:text-text"
              data-testid={`${testId}-group-${group}`}
            >
              <Icon icon={ChevronRight} size="xs" strong className={cn('shrink-0 transition-transform rtl:-scale-x-100', expanded && 'rotate-90')} />
              <span className="flex-1 truncate">{label}</span>
            </button>
            {expanded
              ? items.map(({ section: s, page, label, icon }) => (
                  <NavItem key={page} asChild icon={icon} label={label} current={page === openPage}>
                    {link(
                      s,
                      <>
                        <NavItemBody icon={icon} label={label} />
                      </>,
                    )}
                  </NavItem>
                ))
              : null}
          </div>
        );
      })}
      {entries.length === 0 && loading && !list.query ? (
        <div className="flex flex-col gap-2 px-2 pt-2" aria-busy="true" data-testid={`${testId}-loading`}>
          {[0, 1, 2, 3, 4].map((i) => <Skeleton key={i} className={i % 2 ? 'h-4 w-1/2' : 'h-4 w-2/3'} />)}
        </div>
      ) : entries.length === 0 ? (
        <p className="px-2 pt-2 text-small text-text-muted">{t('settings.searchEmpty')}</p>
      ) : null}
    </nav>
  );
}

const ACCOUNT_TWINS: ReadonlySet<string> = new Set(['staff', 'roles', 'send-windows', 'api-keys', 'developer-apps', 'apps', 'connected-assistants', 'send-limit', 'privacy', 'operator-access', 'activity', 'handovers']);

function AccountTwin({ section }: { section: string }) {
  const { t } = useApp();
  const single = isSingleBusiness(useSession().session);
  if (useAccountStaff() !== true || single) return null;
  return (
    <p className="mb-4 text-small text-text-muted" data-testid="settings-account-twin">
      <Link to="/agency/settings/$section" params={{ section }} className="text-text-accent hover:underline">
        {t('settings.accountTwin.link', { page: t(settingsSectionText(section).name) })}
      </Link>
    </p>
  );
}

function SettingsTabs({ subAccountId, open, tabs }: { subAccountId: string; open: string; tabs: readonly { id: string }[] }) {
  const { t } = useApp();
  return (
    <nav aria-label={t('settings.tabs')} className="scrollbar-quiet -mx-1 mb-6 flex min-h-10 items-end gap-4 overflow-x-auto border-b border-border px-1" data-testid="settings-tabs">
      {tabs.map(({ id }) => (
        <Link
          key={id}
          to="/s/$subAccountId/settings/$section"
          params={{ subAccountId, section: id }}
          aria-current={id === open ? 'page' : undefined}
          className={cn('-mb-px inline-flex h-control shrink-0 items-center border-b-2 px-1 text-body-medium whitespace-nowrap transition-colors', id === open ? 'border-text text-text' : 'border-transparent text-text-muted hover:text-text')}
          data-testid={`settings-tab-${id}`}
        >
          {t(settingsSectionText(id).name)}
        </Link>
      ))}
    </nav>
  );
}

function BackToSettings({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  return (
    <Link
      to="/s/$subAccountId/$module"
      params={{ subAccountId, module: 'settings' }}
      className="tap-area -ms-1 mb-3 inline-flex items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text md:hidden pointer-coarse:relative"
      data-testid="settings-back"
    >
      <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
      {t('settings.all')}
    </Link>
  );
}
