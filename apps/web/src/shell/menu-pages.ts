// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import { Settings } from 'lucide-react';
import { areaCommands } from '../areas/index.ts';
import { settingsSectionText, type AreaCommand } from '../areas/types.ts';
import { moduleTools } from '../api/shell-tools.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { isModuleId, menuLinks, moduleIcons, moduleText, type ModuleId } from '../menu.ts';

export interface MenuPage {
  key: string;
  label: MessageKey;
  module: ModuleId | null;
  icon: LucideIcon;
  path: string;
  tool?: AreaCommand['tool'];
  reads?: AreaCommand['reads'];
  shows: ModuleId | (typeof menuLinks)[number]['id'] | null;
}

const moduleOf = (path: string): ModuleId | null => {
  const head = path.split(/[/?]/)[0] ?? '';
  return isModuleId(head) ? head : null;
};

const commandPage = (c: AreaCommand): MenuPage => {
  const module = moduleOf(c.path) ?? (c.tabOf && isModuleId(c.tabOf) ? c.tabOf : null);
  return { key: `p.${c.id}`, label: c.label, module, icon: c.icon, path: c.path, tool: c.tool, reads: c.reads, shows: module };
};

export function pageOf(key: string): MenuPage | null {
  if (isModuleId(key)) return { key, label: moduleText(key).name, module: key, icon: moduleIcons[key], path: key, shows: key };
  const link = menuLinks.find((l) => l.id === key);
  if (link) return { key, label: link.label, module: null, icon: link.icon, path: link.path, tool: link.tool, shows: link.id };
  if (key.startsWith('p.')) {
    const command = areaCommands.find((c) => c.id === key.slice(2));
    return command && command.atAccount === undefined ? commandPage(command) : null;
  }
  if (key.startsWith('s.')) {
    const section = key.slice(2);
    return { key, label: settingsSectionText(section).name, module: 'settings', icon: Settings, path: `settings/${section}`, shows: 'settings' };
  }
  return null;
}

export function modulePages(module: ModuleId): MenuPage[] {
  const own = areaCommands.find((c) => c.path === module);
  const first = pageOf(module);
  const pages: MenuPage[] = first ? [own ? { ...first, label: own.label } : first] : [];
  for (const c of areaCommands) {
    if (c.path === module || c.under || c.searchOnly || c.atAccount !== undefined) continue;
    if (moduleOf(c.path) === module || c.tabOf === module) pages.push(commandPage(c));
  }
  return pages;
}

export function matchOf(path: string, pathname: string, search: URLSearchParams): number {
  const [bare = '', query = ''] = path.split('?');
  const settings = bare.indexOf('/settings/');
  if (pathname !== bare) return settings > 0 && pathname.startsWith(bare.slice(0, settings + 10)) ? -0.5 : -1;
  const wanted = [...new URLSearchParams(query)];
  return wanted.every(([k, v]) => search.get(k) === v) ? wanted.length : -1;
}

function segmentsOf(path: string): string[] {
  const [bare = '', query = ''] = path.split('?');
  return [...bare.split('/').filter(Boolean), ...[...new URLSearchParams(query)].map(([, value]) => value)];
}

export function prefixOf(path: string, pathname: string, search?: URLSearchParams): number {
  const wanted = segmentsOf(path);
  const here = pathname.split('/').filter(Boolean);
  if (wanted.length <= here.length && wanted.every((s, i) => s === here[i])) return wanted.length;
  const [bare = '', query = ''] = path.split('?');
  const base = bare.split('/').filter(Boolean);
  const asked = [...new URLSearchParams(query)];
  const carried = search !== undefined && asked.length > 0 && base.length < here.length && base.every((s, i) => s === here[i]) && asked.every(([k, v]) => search.get(k) === v);
  return carried ? wanted.length : -1;
}

export function coverOf(page: { path: string; covers?: readonly string[] | undefined }, pathname: string, search?: URLSearchParams): number {
  let most = prefixOf(page.path, pathname, search);
  for (const path of page.covers ?? []) most = Math.max(most, prefixOf(path, pathname, search));
  return most;
}

export function pageKeyAt(path: string, search: string): string | null {
  const listed = menuLinks.find((l) => l.path === path);
  if (listed) return listed.id;
  const query = new URLSearchParams(search);
  let best: { key: string; score: number } | null = null;
  for (const c of areaCommands) {
    if (isModuleId(c.path)) continue;
    const score = matchOf(c.path, path, query);
    if (score > (best?.score ?? -1)) best = { key: `p.${c.id}`, score };
  }
  if (best) return best.key;
  const link = menuLinks.find((l) => l.path === path);
  if (link) return link.id;
  const [head = '', second] = path.split('/');
  if (head === 'settings' && second) return `s.${second}`;
  let under: { key: string; score: number } | null = null;
  for (const c of areaCommands) {
    if (c.atAccount !== undefined || isModuleId(c.path)) continue;
    const score = coverOf(c, path, query);
    if (score > (under?.score ?? 0)) under = { key: menuLinks.find((l) => l.path === c.path)?.id ?? `p.${c.id}`, score };
  }
  if (under) return under.key;
  return isModuleId(head) ? head : null;
}

export function toolsOf(page: MenuPage): readonly string[] {
  if (page.tool) return [page.tool];
  const own = menuLinks.find((l) => l.id === page.shows)?.tool ?? (page.module ? moduleTools[page.module] : undefined);
  return own === undefined ? [] : page.key === 'payments' ? [own, 'payments.orders.list'] : [own];
}

export const commandTools = (c: AreaCommand): readonly string[] => [...toolsOf(commandPage(c)), ...(c.reads ?? [])];

export function opensWith(page: MenuPage, may: (tool: string) => boolean): boolean {
  return [toolsOf(page), page.reads ?? []].every((tools) => tools.length === 0 || tools.some(may));
}

export const commandOpens = (c: AreaCommand, may: (tool: string) => boolean): boolean => opensWith(commandPage(c), may);

export function pageNeeding(path: string, search: string): { name: MessageKey; tools: readonly string[]; label: MessageKey; reads: readonly string[] } | null {
  const page = path.startsWith('settings') ? null : pageOf(pageKeyAt(path, search) ?? '');
  const tools = page ? toolsOf(page) : [];
  return page && tools.length > 0 ? { name: page.tool || !page.module ? page.label : moduleText(page.module).name, tools, label: page.label, reads: page.reads ?? [] } : null;
}
