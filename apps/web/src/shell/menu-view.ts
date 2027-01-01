// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { useApp } from '../app-context.tsx';
import { brandMenuKeys, DEFAULT_GROUPS, DEFAULT_LAYOUT, hasDefaultLabel, menuLinks, OTHER_GROUP_ICON, type LayoutEntries } from '../menu.ts';
import { pageOf, type MenuPage } from './menu-pages.ts';

type BrandMenuItem = ToolOutput<'brands.menu.get'>['items'][number];
export type BrandLinkItem = BrandMenuItem & { link: NonNullable<BrandMenuItem['link']> };

export interface MenuEntry {
  page: MenuPage;
  label: string;
}

export interface MenuGroup {
  kind: 'group';
  id: string;
  label: string;
  icon: LucideIcon;
  pages: MenuEntry[];
  home: MenuEntry | null;
}

type MenuRow = { kind: 'page'; entry: MenuEntry } | MenuGroup | { kind: 'link'; item: BrandLinkItem };

const isLink = (item: BrandMenuItem): item is BrandLinkItem => item.link !== undefined;
const keyOf = (item: BrandMenuItem) => (item.link ? undefined : brandMenuKeys.find((k) => k.key === item.key));
const keyed = (id: string) => brandMenuKeys.some((k) => k.shows === id);

export function worded(items: readonly BrandMenuItem[], words: Readonly<Record<string, string>> | undefined): BrandMenuItem[] {
  return items.map((item) => ({ ...item, label: (item.label === keyOf(item)?.label ? words?.[`module.${item.key}`] : undefined) ?? item.label }));
}

export function menuView({ items, layout, t, opens }: { items: readonly BrandMenuItem[] | undefined; layout: LayoutEntries | null | undefined; t: ReturnType<typeof useApp>['t']; opens: (page: MenuPage) => boolean | 'here' }) {
  const names = new Map<string, string | undefined>();
  for (const item of items ?? []) {
    const known = keyOf(item);
    if (known?.shows) names.set(known.shows, item.label !== known.label ? item.label : undefined);
  }
  const entry = (key: string, named?: string): MenuEntry | null => {
    const page = pageOf(key);
    const open = page !== null && opens(page);
    if (!page || !open) return null;
    const owner = page.shows ?? '';
    if (open !== 'here' && items !== undefined && keyed(owner) && !names.has(owner)) return null;
    return { page, label: (page.key === owner ? names.get(owner) : undefined) ?? named ?? t(page.label) };
  };
  const grouped = (layout ?? DEFAULT_LAYOUT).flatMap((e): (Extract<MenuRow, { kind: 'page' }> | MenuGroup)[] => {
    if (e.hidden) return [];
    if (e.type === 'item') {
      const found = entry(e.key, e.label);
      return found ? [{ kind: 'page', entry: found }] : [];
    }
    const pages = e.items.flatMap((i) => (i.hidden ? [] : (entry(i.key, i.label) ?? [])));
    if (pages.length === 0) return [];
    const only = pages.length === 1 && pages[0]?.page.module === pages[0]?.page.key ? (pages[0] ?? null) : null;
    const defaults = DEFAULT_GROUPS[e.id];
    const label = defaults && hasDefaultLabel(e.id, e.label) ? t(defaults.label) : e.label;
    return [{ kind: 'group', id: e.id, label: (only ? names.get(only.page.key) : undefined) ?? label, icon: defaults?.icon ?? OTHER_GROUP_ICON, pages, home: only }];
  });
  const order = (items ?? []).flatMap((item) => {
    const known = keyOf(item);
    return known ? [brandMenuKeys.indexOf(known)] : [];
  });
  const ordered = !layout && items !== undefined && order.some((n, i) => n < (order[i - 1] ?? 0));
  const links = (items ?? []).filter(isLink);
  const rows: MenuRow[] = ordered
    ? items.flatMap((item): MenuRow[] => {
        if (isLink(item)) return [{ kind: 'link', item }];
        const key = keyOf(item)?.shows;
        if (!key) return [];
        return [key, ...menuLinks.filter((l) => l.after === key && !keyed(l.id)).map((l) => l.id)].flatMap((k) => {
          const found = entry(k);
          return found ? [{ kind: 'page', entry: found }] : [];
        });
      })
    : grouped;
  return { entry, grouped, rows, links: ordered ? [] : links, ordered };
}
