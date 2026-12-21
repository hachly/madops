// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, Menu, MenuCollapsed, Sheet, SheetContent, Tooltip, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, NavGroup, NavItem, NavItemBody, cn } from '@mados/ui';
import { useMatch, useNavigate } from '@tanstack/react-router';
import { startTransition, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import { AppLink } from '../account/parts.tsx';
import { ArrowLeft, ChevronDown, ChevronRight, ExternalLink, History, Link2, Pencil, Pin, PinOff, Sparkles, type LucideIcon } from 'lucide-react';
import { prepareIntent } from '../api/route-reads.ts';
import { preloadable, usePrepareOnIntent } from '../routes/intent.ts';
import { loadScreen } from '../routes/screens.ts';
import { inboxInput, useInboxState, useInboxTotals } from '../conversations/inbox-state.ts';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { ScriptMenuLinks } from '../extensions/host.tsx';
import { DEFAULT_GROUPS, DEFAULT_LAYOUT, OTHER_GROUP_ICON, brandMenuKeys, menuLinks, moduleIcons, moduleIds, moduleText, moduleTools, type LayoutEntries, type LayoutEntry, type ModuleId } from '../menu.ts';
import { commandToolsHere } from '../areas/index.ts';
import { modulePages, pageKeyAt, pageOf, type MenuPage } from './menu-pages.ts';
import { useRecentPages } from './recent-pages.ts';
import { CommunityLink } from './community.tsx';
import { useParkedPage } from './parked.tsx';
import { AccountScope } from './scope.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { SettingsMenuSlot } from './slots.tsx';

const { View: MenuEditor, prepare: prepareEditor } = preloadable(async () => (await import('./menu-editor.tsx')).MenuEditor);

const MENU_TOOLS = [...commandToolsHere, ...Object.values(moduleTools), ...menuLinks.map((l) => l.tool), 'menu.pins.set'];

export type BrandMenu = ToolOutput<'brands.menu.get'>;
type BrandMenuItem = BrandMenu['items'][number];
type BrandLinkItem = BrandMenuItem & { link: NonNullable<BrandMenuItem['link']> };

export const menuLinkPath = (key: string) => `link/${encodeURIComponent(key)}`;

function UnreadConversations({ label }: { label: string }) {
  const onInbox = useMatch({ from: '/s/$subAccountId/conversations', shouldThrow: false, select: () => true });
  const [state] = useInboxState();
  // Every inbox filter returns the unread total for the entire inbox.
  const page = useToolQuery('conversations.list', onInbox ? inboxInput(state) : null, false);
  const badge = useInboxTotals(!onInbox || page.error !== null);
  const query = onInbox && !page.error ? page : badge;
  const { cache } = useApi();
  const count = query.data?.unreadTotal;
  const last = useRef<{ cache: typeof cache; count: number } | null>(null);
  useEffect(() => {
    if (count !== undefined) last.current = { cache, count };
    else if (query.error) last.current = null;
  }, [cache, count, query.error]);
  const visible = query.loading && last.current?.cache === cache ? last.current.count : count;
  return <NavItemBody icon={moduleIcons.conversations} label={label} count={visible} />;
}

function useModuleIntent(module: ModuleId | null, href: string | undefined, current: boolean) {
  const api = useOptionalApi();
  const { prefs: { timeZone } } = useApp();
  const prepare = useCallback(() => {
    if (current || !module || !api || href !== `/s/${api.subAccountId}/${module}`) return;
    // Calendar needs the bookings first to request the names on the grid.
    if (module === 'calendars') {
      prepareIntent(module, api, timeZone);
      loadScreen(module);
      return;
    }
    loadScreen(module);
    prepareIntent(module, api, timeZone);
  }, [api, module, current, href, timeZone]);
  return usePrepareOnIntent(prepare);
}

function MenuLink({ subAccountId, module, current, counted = false, label: named, indent = false }: { subAccountId: string; module: ModuleId; current: boolean; counted?: boolean; label?: string | undefined; indent?: boolean }) {
  const { t } = useApp();
  const api = useOptionalApi();
  const label = named ?? t(moduleText(module).name);
  const href = `/s/${subAccountId}/${module}`;
  const intent = useModuleIntent(module, href, current);
  return (
    <NavItem asChild current={current} icon={moduleIcons[module]} label={label} className={cn(indent && 'menu:ps-8 group-data-collapsed/menu:ps-0')}>
      <AppLink href={href} data-module={module} {...intent}>
        {module === 'conversations' && api && counted ? <UnreadConversations label={label} /> : <NavItemBody icon={moduleIcons[module]} label={label} />}
      </AppLink>
    </NavItem>
  );
}

export function SettingsMenu({ backHref, label }: { backHref: string; label: string }) {
  const { t } = useApp();
  return (
    <nav aria-label={label} className="flex min-h-0 flex-1 flex-col">
      <AppLink
        href={backHref}
        className="mx-2 inline-flex h-nav-item w-fit items-center gap-1.5 rounded-sm px-2 text-body-medium text-text-secondary transition-colors hover:bg-sidebar-control hover:text-text"
        data-testid="settings-menu-back"
      >
        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
        {t('shell.menu.back')}
      </AppLink>
      <p className="px-4 pt-3 pb-1 text-heading text-text">{t(moduleText('settings').name)}</p>
      <SettingsMenuSlot />
    </nav>
  );
}

function CustomLink({ subAccountId, item, current }: { subAccountId: string; item: BrandLinkItem; current: boolean }) {
  const { t } = useApp();
  const body = (
    <>
      <NavItemBody icon={Link2} label={item.label} />
      <Icon icon={ExternalLink} size="sm" className="shrink-0 opacity-70 group-data-collapsed/menu:hidden" />
    </>
  );
  return (
    <NavItem asChild current={current} icon={Link2} label={item.label}>
      {item.link.openIn === 'new-tab' ? (
        <a href={item.link.url} target="_blank" rel="noopener noreferrer" data-menu-custom={item.key} data-testid={`menu-custom-${item.key}`}>
          {body}
          <span className="sr-only">{t('shell.menu.newTab')}</span>
        </a>
      ) : (
        <AppLink href={`/s/${subAccountId}/${menuLinkPath(item.key)}`} data-menu-custom={item.key} data-testid={`menu-custom-${item.key}`}>
          {body}
        </AppLink>
      )}
    </NavItem>
  );
}

function brandView(items: readonly BrandMenuItem[] | undefined) {
  const listed = new Map<string, string | undefined>();
  for (const item of items ?? []) {
    const known = keyOf(item);
    if (known?.shows) listed.set(known.shows, item.label !== known.label ? item.label : undefined);
  }
  return {
    keeps: (id: string) => items === undefined || !keyed(id) || listed.has(id),
    renamed: (id: string) => listed.get(id),
  };
}

const defaultLabel = (id: string) => DEFAULT_LAYOUT.flatMap((e) => (e.type === 'group' && e.id === id ? [e.label] : []))[0];

const moduleKeysInOrder: string[] = moduleIds.filter((m) => m !== 'settings');

const keyed = (id: string) => brandMenuKeys.some((k) => k.shows === id);
const keyOf = (item: BrandMenuItem) => (item.link ? undefined : brandMenuKeys.find((k) => k.key === item.key));
const isLink = (item: BrandMenuItem): item is BrandLinkItem => item.link !== undefined;

const openKey = (userId: string) => `madops.menu-groups.${userId}`;

function useOpenGroups(userId: string | null): [ReadonlySet<string>, (id: string, open: boolean) => void] {
  const [open, setOpen] = useState<ReadonlySet<string>>(() => {
    try {
      const parsed: unknown = JSON.parse((userId && localStorage.getItem(openKey(userId))) || '[]');
      return new Set(Array.isArray(parsed) ? parsed.filter((g): g is string => typeof g === 'string') : []);
    } catch {
      return new Set();
    }
  });
  const set = useCallback(
    (id: string, now: boolean) =>
      setOpen((was) => {
        const next = new Set(was);
        if (now) next.add(id);
        else next.delete(id);
        try {
          if (userId) localStorage.setItem(openKey(userId), JSON.stringify([...next]));
        } catch {
        }
        return next;
      }),
    [userId],
  );
  return [open, set];
}

export interface MenuPins {
  pins: readonly string[];
  toggle?: (key: string) => void;
}

export interface SubAccountMenuProps {
  subAccountId: string;
  current: ModuleId | null;
  path: string;
  search?: string;
  onAssistant?: () => void;
  settingsInMenu?: boolean;
  brandMenu?: BrandMenu | undefined;
  layout?: LayoutEntries | null | undefined;
  pins?: MenuPins;
  userId?: string | null;
  editLayouts?: ToolOutput<'menu.layouts.list'>['layouts'] | null;
  placeName?: string;
  onLayoutSaved?: () => void;
}

interface Shown {
  page: MenuPage;
  label: string;
  href: string;
}

export function SubAccountMenu({ subAccountId, current, path, search = '', onAssistant, settingsInMenu = false, brandMenu, layout, pins, userId = null, editLayouts = null, placeName = '', onLayoutSaved }: SubAccountMenuProps) {
  const { t } = useApp();
  const api = useOptionalApi();
  const { may, probe } = useMay(MENU_TOOLS);
  const collapsed = useContext(MenuCollapsed);
  const recent = useRecentPages(userId, subAccountId);
  const [openGroups, setOpenGroup] = useOpenGroups(userId);
  const [allOpen, setAllOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const editIntent = usePrepareOnIntent(prepareEditor);
  const parked = useParkedPage();
  const onAllPages = () => setAllOpen(true);
  if (settingsInMenu && current === 'settings') return <SettingsMenu backHref={`/s/${subAccountId}/home`} label={t('nav.label')} />;
  if (editing && editLayouts && !collapsed) {
    return (
      <nav aria-label={t('nav.label')} className="flex min-h-0 flex-1 flex-col">
        <AccountScope>
          <MenuEditor subAccountId={subAccountId} placeName={placeName} layouts={editLayouts} onDone={() => setEditing(false)} onSaved={() => onLayoutSaved?.()} />
        </AccountScope>
      </nav>
    );
  }

  const here = pageKeyAt(path, search);
  const brand = brandView(brandMenu?.items);
  const mayPage = (page: MenuPage) => {
    if (page.shows === null || page.shows === 'settings') return true;
    const link = menuLinks.find((l) => l.id === page.shows);
    const tool = link ? link.tool : moduleTools[page.shows as ModuleId];
    return may === undefined || mayShow(may, tool);
  };
  const shown = (key: string, named?: string): Shown | null => {
    const page = pageOf(key);
    if (!page || (page.tool && !may?.has(page.tool))) return null;
    const own = page.key === here || (page.module !== null && page.key === page.module && page.module === current);
    const owner = page.shows ?? '';
    if ((parked(page.key) && !own) || !mayPage(page) || (!own && owner !== '' && !brand.keeps(owner))) return null;
    const label = (page.key === owner ? brand.renamed(owner) : undefined) ?? named ?? t(page.label);
    return { page, label, href: `/s/${subAccountId}/${page.path}` };
  };
  const entries = (layout ?? DEFAULT_LAYOUT).filter((e) => !e.hidden);
  const listed = new Set(entries.flatMap((e) => (e.type === 'item' ? [e.key] : e.items.filter((i) => !i.hidden).map((i) => i.key))));
  const isCurrent = (page: MenuPage) => page.key === here || (page.module === current && page.key === current && !(here !== null && here !== current && listed.has(here)));
  const pinned = new Set(pins?.pins ?? []);
  if (pins?.toggle && may !== undefined && !mayShow(may, 'menu.pins.set')) pins = { pins: pins.pins };

  const row = (s: Shown, depth: 0 | 1 = 0) => (
    <PageRow key={s.page.key} subAccountId={subAccountId} shown={s} current={isCurrent(s.page)} depth={depth} counted={s.page.key === 'conversations' && api !== null && may !== undefined && mayShow(may, moduleTools.conversations)} pin={pins?.toggle ? { on: pinned.has(s.page.key), toggle: pins.toggle } : undefined} />
  );

  const order = (brandMenu?.items ?? []).flatMap((item) => {
    const known = keyOf(item);
    return known ? [brandMenuKeys.indexOf(known)] : [];
  });
  const reordered = order.some((n, i) => i > 0 && n < (order[i - 1] ?? 0));
  const brandOrdered = !layout && reordered && brandMenu !== undefined;
  return (
    <nav aria-label={t('nav.label')} className="flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 flex-col gap-px scrollbar-quiet overflow-y-auto px-2 pb-2" data-testid="menu-scroll">
      <Recents pins={pins} recent={recent} shown={shown} onAllPages={onAllPages} top={new Set(entries.flatMap((e) => (e.type === 'item' ? [e.key] : [])))} />
      <NavGroup>
        {onAssistant ? (
          <NavItem asChild icon={Sparkles} label={t('shell.assistant.label')}>
            <button type="button" onClick={onAssistant} className="text-start" data-testid="menu-assistant">
              <NavItemBody icon={Sparkles} label={t('shell.assistant.label')} />
            </button>
          </NavItem>
        ) : null}
        {brandOrdered
          ? brandMenu.items.flatMap((item) => {
              if (isLink(item)) return [<CustomLink key={`custom:${item.key}`} subAccountId={subAccountId} item={item} current={path === menuLinkPath(item.key)} />];
              const shows = keyOf(item)?.shows;
              const key = shows ?? null;
              const s = key ? shown(key) : null;
              const after = key ? menuLinks.filter((l) => l.after === key && !keyed(l.id)).flatMap((l) => shown(l.id) ?? []) : [];
              return [...(s ? [row(s)] : []), ...after.map((a) => row(a))];
            })
          : null}
        {brandOrdered ? null : entries.map((entry) => {
          if (entry.type === 'item') {
            const s = shown(entry.key, entry.label);
            return s ? row(s) : null;
          }
          const children = entry.items.filter((i) => !i.hidden).flatMap((i) => shown(i.key, i.label) ?? []);
          const only = children.length === 1 && children[0]?.page.module !== null && children[0]?.page.key === children[0]?.page.module ? children[0] : null;
          if (children.length === 0) return null;
          const holdsHere = children.some((c) => isCurrent(c.page));
          const defaults = DEFAULT_GROUPS[entry.id];
          const label = defaults && entry.label === defaultLabel(entry.id) ? t(defaults.label) : entry.label;
          return (
            <MenuGroupRow
              key={`group:${entry.id}`}
              id={entry.id}
              label={label}
              icon={defaults?.icon ?? OTHER_GROUP_ICON}
              open={holdsHere || openGroups.has(entry.id)}
              current={holdsHere}
              collapsed={collapsed}
              onOpen={(now) => setOpenGroup(entry.id, now)}
              items={children}
              row={(s) => row(s, 1)}
              {...(only ? { home: only } : {})}
            />
          );
        })}
      </NavGroup>
      {brandMenu && !brandOrdered && brandMenu.items.some(isLink) ? (
        <NavGroup>
          {brandMenu.items.filter(isLink).map((item) => (
            <CustomLink key={`custom:${item.key}`} subAccountId={subAccountId} item={item} current={path === menuLinkPath(item.key)} />
          ))}
        </NavGroup>
      ) : null}
      {api ? probe : null}
      {api ? <ScriptMenuLinks /> : null}
      </div>
      <div className="flex shrink-0 flex-col border-t border-border px-2 py-1.5" data-testid="menu-foot">
        <CommunityLink />
        <div className="group/row relative">
          <MenuLink subAccountId={subAccountId} module="settings" current={current === 'settings'} />
          {editLayouts && !collapsed ? (
            <Tooltip label={t('shell.menu.edit')} side="right">
              <button
                type="button"
                {...editIntent}
                onClick={() => startTransition(() => setEditing(true))}
                aria-label={t('shell.menu.edit')}
                className="absolute end-2 top-1/2 inline-flex size-control-sm -translate-y-1/2 items-center justify-center rounded-sm text-text-muted hover:bg-sidebar-control hover:text-text"
                data-testid="menu-edit"
              >
                <Icon icon={Pencil} size="sm" />
              </button>
            </Tooltip>
          ) : null}
        </div>
      </div>
      <AllPages open={allOpen} onOpenChange={setAllOpen} recent={recent} entries={entries} shown={shown} pins={pins} />
    </nav>
  );
}

function AllPages({ open, onOpenChange, recent, entries, shown, pins }: { open: boolean; onOpenChange: (open: boolean) => void; recent: readonly string[]; entries: LayoutEntries; shown: (key: string) => Shown | null; pins: MenuPins | undefined }) {
  const { t } = useApp();
  const navigate = useNavigate();
  if (!open) return null;
  const placed = new Set<string>();
  const sections: { id: string; label: string; rows: Shown[] }[] = [];
  const recentRows = recent.flatMap((k) => shown(k) ?? []);
  if (recentRows.length > 0) sections.push({ id: 'recent', label: t('shell.menu.recent'), rows: recentRows });
  const add = (id: string, label: string, keys: string[]) => {
    const rows = keys.flatMap((k) => {
      if (placed.has(k)) return [];
      placed.add(k);
      const page = pageOf(k);
      const own = page?.module && page.key === page.module ? modulePages(page.module).map((p) => p.key) : [k];
      return own.flatMap((key) => {
        placed.add(key);
        return shown(key) ?? [];
      });
    });
    if (rows.length > 0) sections.push({ id, label, rows });
  };
  for (const e of entries) {
    if (e.hidden) continue;
    if (e.type === 'item') add(`item:${e.key}`, '', [e.key]);
    else add(e.id, DEFAULT_GROUPS[e.id] && e.label === defaultLabel(e.id) ? t(DEFAULT_GROUPS[e.id]?.label ?? 'nav.label') : e.label, e.items.map((i) => i.key));
  }
  add('other', t('shell.menu.otherPages'), [...moduleKeysInOrder, ...menuLinks.map((l) => l.id)]);
  const pinned = new Set(pins?.pins ?? []);
  return (
    <Sheet open onOpenChange={onOpenChange}>
      <SheetContent side="start" title={t('shell.menu.allPages')} closeLabel={t('shell.close')} className="w-80 max-w-full gap-0" data-testid="menu-all-pages">
        <div className="-mx-2 flex min-h-0 flex-1 flex-col overflow-y-auto pb-4">
          {sections.map((section) => (
            <section key={section.id} aria-label={section.label || undefined} className="flex flex-col pt-3">
              {section.label ? <p className="px-2 pb-1 text-caption-medium text-text-muted">{section.label}</p> : null}
              {section.rows.map((s) => (
                <div key={`${section.id}:${s.page.key}`} className="group/row relative">
                  <button
                    type="button"
                    onClick={() => {
                      onOpenChange(false);
                      void navigate({ href: s.href });
                    }}
                    className="flex h-control w-full items-center gap-2 rounded-sm px-2 text-start text-body text-text hover:bg-hover"
                    data-all-page={s.page.key}
                  >
                    <Icon icon={s.page.icon} size="sm" className="shrink-0 text-text-muted" />
                    <span className="min-w-0 flex-1 truncate">{s.label}</span>
                  </button>
                  {pins?.toggle ? (
                    <button
                      type="button"
                      onClick={() => pins.toggle?.(s.page.key)}
                      aria-label={t(pinned.has(s.page.key) ? 'shell.menu.unpin' : 'shell.menu.pin', { page: s.label })}
                      aria-pressed={pinned.has(s.page.key)}
                      className={cn('absolute end-1 top-1/2 size-6 -translate-y-1/2 pointer-coarse:size-control-sm items-center justify-center rounded-sm text-text-muted hover:bg-hover hover:text-text focus-visible:inline-flex group-hover/row:inline-flex', pinned.has(s.page.key) ? 'inline-flex' : 'hidden')}
                    >
                      <Icon icon={pinned.has(s.page.key) ? PinOff : Pin} size="sm" />
                    </button>
                  ) : null}
                </div>
              ))}
            </section>
          ))}
        </div>
      </SheetContent>
    </Sheet>
  );
}

export function ModuleCrumb({ subAccountId, module, layout, title }: { subAccountId: string; module: ModuleId; layout: LayoutEntries | null | undefined; title: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const { may, probe } = useMay(MENU_TOOLS);
  const parked = useParkedPage();
  const entries = (layout ?? DEFAULT_LAYOUT).filter((e) => !e.hidden);
  const mayKey = (key: string) => {
    const page = pageOf(key);
    if (!page || (page.tool && !may?.has(page.tool)) || (parked(page.key) && page.key !== module)) return null;
    const link = menuLinks.find((l) => l.id === page.shows);
    const tool = link ? link.tool : page.shows === null || page.shows === 'settings' ? null : moduleTools[page.shows as ModuleId];
    return page.key === module || may === undefined || tool === null || tool === undefined || mayShow(may, tool) ? page : null;
  };
  const groupLabel = (e: Extract<LayoutEntry, { type: 'group' }>) => {
    const defaults = DEFAULT_GROUPS[e.id];
    return defaults && e.label === defaultLabel(e.id) ? t(defaults.label) : e.label;
  };
  const heading = (inner: ReactNode = title) => <h1 className="min-w-0 truncate text-heading text-text" data-testid="module-title">{inner}</h1>;
  const group = entries.find((e): e is Extract<LayoutEntry, { type: 'group' }> => e.type === 'group' && e.items.some((i) => !i.hidden && i.key === module));
  if (!group) return <>{probe}{heading()}</>;
  const label = groupLabel(group);
  const siblings = group.items.filter((i) => !i.hidden).flatMap((i) => mayKey(i.key) ?? []);
  const places = entries.flatMap((e) => {
    const page = (e.type === 'item' ? [e.key] : e.items.filter((i) => !i.hidden).map((i) => i.key)).map(mayKey).find((p) => p !== null);
    if (!page) return [];
    return [{ id: e.type === 'item' ? e.key : e.id, label: e.type === 'item' ? (e.label ?? t(page.label)) : groupLabel(e), icon: e.type === 'item' ? page.icon : (DEFAULT_GROUPS[e.id]?.icon ?? OTHER_GROUP_ICON), page, here: e === group }];
  });
  const go = (page: MenuPage) => void navigate({ href: `/s/${subAccountId}/${page.path}` });
  const siblingItems = siblings.map((page) => (
    <MenuItem key={page.key} onSelect={() => go(page)} className={cn(page.key === module && 'text-text-accent')} data-crumb-page={page.key}>
      <Icon icon={page.icon} size="sm" />
      <span className="flex-1 truncate">{t(page.label)}</span>
    </MenuItem>
  ));
  const merged = title === label || group.items.filter((i) => !i.hidden).length === 1;
  const crumbLook = 'inline-flex min-w-0 shrink-0 items-center gap-0.5 rounded-sm px-1 hover:bg-hover hover:text-text pointer-coarse:min-h-control';
  return (
    <>
      {probe}
      <Menu>
        {(() => {
          const trigger = (
            <MenuTrigger asChild>
              <button type="button" className={cn(crumbLook, merged ? 'text-heading text-text' : 'text-title-sm text-text-muted')} data-testid="module-group-crumb">
                {label}
                <Icon icon={ChevronDown} size="xs" />
              </button>
            </MenuTrigger>
          );
          return merged ? heading(trigger) : trigger;
        })()}
        <MenuContent align="start" className="min-w-56">
          {merged && siblings.length > 1 ? (
            <>
              <MenuLabel>{label}</MenuLabel>
              {siblingItems}
              <MenuSeparator />
            </>
          ) : null}
          {places.map((place) => (
            <MenuItem key={place.id} onSelect={() => go(place.page)} className={cn(place.here && 'text-text-accent')} data-crumb-place={place.id}>
              <Icon icon={place.icon} size="sm" />
              <span className="flex-1 truncate">{place.label}</span>
            </MenuItem>
          ))}
        </MenuContent>
      </Menu>
      {merged ? null : (
        <>
          <Icon icon={ChevronRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
          {siblings.length > 1 ? (
            <Menu>
              {heading(
                <MenuTrigger asChild>
                  <button type="button" className={crumbLook} data-testid="module-crumb">
                    {title}
                    <Icon icon={ChevronDown} size="xs" />
                  </button>
                </MenuTrigger>,
              )}
              <MenuContent align="start" className="min-w-56">
                <MenuLabel>{label}</MenuLabel>
                {siblingItems}
              </MenuContent>
            </Menu>
          ) : (
            <span className="min-w-0 px-1">{heading()}</span>
          )}
        </>
      )}
    </>
  );
}

function PageRow({ subAccountId, shown, current, depth, counted, pin }: { subAccountId: string; shown: Shown; current: boolean; depth: 0 | 1; counted: boolean; pin: { on: boolean; toggle: (key: string) => void } | undefined }) {
  const { t } = useApp();
  const { page, label, href } = shown;
  const isModule = page.module !== null && page.key === page.module;
  return (
    <div className="group/row relative">
      {isModule ? (
        <MenuLink subAccountId={subAccountId} module={page.module as ModuleId} current={current} counted={counted} label={label} indent={depth === 1} />
      ) : (
        <NavItem asChild current={current} icon={page.icon} label={label} className={cn(depth === 1 && 'menu:ps-8 group-data-collapsed/menu:ps-0')}>
          <AppLink href={href} data-menu-link={page.key}>
            <NavItemBody icon={page.icon} label={label} />
          </AppLink>
        </NavItem>
      )}
      {pin ? (
        <button
          type="button"
          onClick={() => pin.toggle(page.key)}
          aria-label={t(pin.on ? 'shell.menu.unpin' : 'shell.menu.pin', { page: label })}
          aria-pressed={pin.on}
          className="absolute end-2 top-1/2 hidden size-6 -translate-y-1/2 pointer-coarse:size-control-sm items-center justify-center rounded-sm text-text-muted hover:bg-sidebar-control hover:text-text focus-visible:inline-flex group-hover/row:inline-flex group-data-collapsed/menu:hidden"
          data-testid={`menu-pin-${page.key}`}
        >
          <Icon icon={pin.on ? PinOff : Pin} size="sm" />
        </button>
      ) : null}
    </div>
  );
}

function MenuGroupRow({ id, label, icon, open, current, collapsed, onOpen, items, row, home }: { id: string; label: string; icon: LucideIcon; open: boolean; current: boolean; collapsed: boolean; onOpen: (open: boolean) => void; items: Shown[]; row: (s: Shown) => ReactNode; home?: Shown }) {
  const navigate = useNavigate();
  const intent = useModuleIntent(home?.page.module ?? null, home?.href, current);
  if (home && home.page.module) {
    return (
      <div className="flex flex-col" data-menu-group={id}>
        <NavItem asChild icon={icon} label={label} current={current}>
          <AppLink href={home.href} data-module={home.page.module} {...intent}>
            <NavItemBody icon={icon} label={label} />
          </AppLink>
        </NavItem>
      </div>
    );
  }
  if (collapsed) {
    return (
      <Menu>
        <MenuTrigger asChild>
          <NavItem asChild icon={icon} label={label} current={current}>
            <button type="button" className="text-start" data-menu-group={id}>
              <NavItemBody icon={icon} label={label} />
            </button>
          </NavItem>
        </MenuTrigger>
        <MenuContent side="right" align="start" className="min-w-56">
          <MenuLabel>{label}</MenuLabel>
          {items.map((s) => (
            <MenuItem key={s.page.key} onSelect={() => void navigate({ href: s.href })} data-menu-link={s.page.key}>
              <Icon icon={s.page.icon} size="sm" />
              <span className="flex-1 truncate">{s.label}</span>
            </MenuItem>
          ))}
        </MenuContent>
      </Menu>
    );
  }
  return (
    <div className="flex flex-col" data-menu-group={id}>
      <NavItem asChild icon={icon} label={label}>
        <button type="button" aria-expanded={open} onClick={() => onOpen(!open)} className={cn('text-start', current && 'text-text')}>
          <NavItemBody icon={icon} label={label} />
          <Icon icon={ChevronRight} size="sm" className={cn('shrink-0 opacity-70 transition-transform rtl:-scale-x-100', open && 'rotate-90 rtl:rotate-90')} />
        </button>
      </NavItem>
      {open ? <div className="flex flex-col">{items.map(row)}</div> : null}
    </div>
  );
}

function Recents({ pins, recent, shown, onAllPages, top }: { pins: MenuPins | undefined; recent: readonly string[]; shown: (key: string) => Shown | null; onAllPages: (() => void) | undefined; top: ReadonlySet<string> }) {
  const { t } = useApp();
  const collapsed = useContext(MenuCollapsed);
  const pinnedRows = (pins?.pins ?? []).flatMap((k) => shown(k) ?? []);
  const pinnedKeys = new Set(pinnedRows.map((r) => r.page.key));
  const recentRows = recent.filter((k) => !pinnedKeys.has(k) && !top.has(k)).flatMap((k) => shown(k) ?? []).slice(0, 3);
  const named = (s: Shown) => (s.page.module && s.page.module !== 'settings' && s.page.key !== s.page.module ? `${t(moduleText(s.page.module).name)} › ${s.label}` : s.label);
  if (collapsed) {
    if (!onAllPages) return null;
    return (
      <div className="flex justify-center pb-1">
        <Tooltip label={t('shell.menu.recents')} side="right">
          <button
            type="button"
            onClick={onAllPages}
            aria-label={t('shell.menu.recents')}
            className="inline-flex h-nav-item w-full items-center justify-center rounded-sm text-text-secondary transition-colors hover:bg-sidebar-control hover:text-text"
            data-testid="menu-recents"
          >
            <Icon icon={History} />
          </button>
        </Tooltip>
      </div>
    );
  }
  if (pinnedRows.length === 0 && recentRows.length === 0 && !onAllPages) return null;
  const line = (s: Shown, pinnedRow: boolean) => (
    <div key={`recent:${s.page.key}`} className="group/row relative">
      <AppLink
        href={s.href}
        className="flex h-nav-item items-center gap-2 rounded-sm px-2 text-body-medium text-text-secondary transition-colors hover:bg-sidebar-control hover:text-text"
        data-recent={s.page.key}
      >
        <Icon icon={s.page.icon} size="sm" className="shrink-0" />
        <span className="min-w-0 flex-1 truncate">{named(s)}</span>
      </AppLink>
      {pinnedRow && pins?.toggle ? (
        <button
          type="button"
          onClick={() => pins.toggle?.(s.page.key)}
          aria-label={t('shell.menu.unpin', { page: s.label })}
          aria-pressed
          className="absolute end-2 top-1/2 inline-flex size-6 -translate-y-1/2 pointer-coarse:size-control-sm items-center justify-center rounded-sm text-text-muted hover:bg-sidebar-control hover:text-text"
          data-testid={`menu-unpin-${s.page.key}`}
        >
          <Icon icon={Pin} size="sm" />
        </button>
      ) : null}
    </div>
  );
  return (
    <section aria-label={t('shell.menu.recents')} className="flex flex-col pb-1" data-testid="menu-recents-list">
      <div className="flex items-center justify-between px-2 pt-1 pb-1">
        <span className="text-caption-medium text-text-muted">{t('shell.menu.recents')}</span>
        {onAllPages ? (
          <button type="button" onClick={onAllPages} className="tap-area inline-flex items-center gap-0.5 text-caption text-text-muted hover:text-text pointer-coarse:relative" data-testid="menu-view-all">
            {t('shell.menu.viewAll')}
            <Icon icon={ChevronRight} size="xs" className="rtl:-scale-x-100" />
          </button>
        ) : null}
      </div>
      {pinnedRows.map((s) => line(s, true))}
      {recentRows.map((s) => line(s, false))}
    </section>
  );
}
