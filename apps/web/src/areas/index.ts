// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { area as account, clientBillingSection, clientHandoverSection } from '../account/area.tsx';
import { WORK_APPS } from '../account/work-apps.ts';
import { area as ai } from '../ai/area.tsx';
import { area as automation } from '../automation/area.tsx';
import { area as crm } from '../crm/area.tsx';
import { area as marketing } from '../marketing/area.tsx';
import { area as messaging } from '../messaging/area.tsx';
import { area as money } from '../money/area.tsx';
import { area as portal } from '../portal/area.tsx';
import { area as sites } from '../sites/area.tsx';
import type { ComponentType } from 'react';
import type { ToolName } from '../api/tools.generated.ts';
import { SETTINGS_GROUPS, type AreaCommand, type RecordSidePart, type SettingsSection } from './types.ts';
import type { MessageKey } from '../i18n/translator.ts';

export const areas = { account, crm, messaging, automation, money, sites, portal, marketing, ai };

const all = Object.values(areas);

export const settingsSections: readonly SettingsSection[] = SETTINGS_GROUPS.flatMap((group) => all.flatMap((a) => a.settings.filter((s) => s.group === group)));
const ownPages = [clientBillingSection, clientHandoverSection];
export const clientSettingsSections = SETTINGS_GROUPS.flatMap(group =>
  [...settingsSections.filter(section => !ownPages.some(own => own.id === section.id)), ...ownPages].filter(section => section.group === group));
export const atAccount = (s: SettingsSection): boolean => s.group === 'agency';
const toolsOf = (sections: readonly SettingsSection[]): readonly ToolName[] => [...new Set(sections.map((s) => s.tool))].sort();
export const settingsToolsHere = toolsOf(clientSettingsSections.filter((s) => !atAccount(s)));
export const settingsToolsAtAccount = toolsOf(settingsSections.filter(atAccount));

export const areaShellParts: readonly ComponentType[] = all.flatMap((a) => a.shell ?? []);

export function recordSideParts(kind: string): readonly RecordSidePart[] {
  return all.flatMap((a) => (a.recordSide ?? []).filter((part) => part.kinds.includes(kind)));
}

export const areaCommands: readonly AreaCommand[] = all.flatMap((a) => a.commands);

export const commandToolsHere = [...new Set(areaCommands.flatMap((c) => [...(c.tool ? [c.tool] : []), ...(c.reads ?? [])]))];

export function settingsSection(id: string): SettingsSection | null {
  return settingsSections.find((s) => s.id === id) ?? null;
}

export const SETTINGS_PAGES: Readonly<Record<string, { label?: MessageKey; tabs: readonly string[] }>> = {
  staff: { tabs: ['staff', 'roles'] },
  privacy: { tabs: ['privacy', 'operator-access'] },
  'custom-metrics': { label: 'settings.page.reporting', tabs: ['custom-metrics', 'site-analytics'] },
  'client-portal': { tabs: ['client-portal'] },
  ai: { tabs: ['ai', 'ai-usage', 'ai-own-keys', 'connected-assistants', 'send-limit'] },
  'custom-fields': { tabs: ['custom-fields', 'custom-values'] },
  objects: { tabs: ['objects', 'link-labels'] },
  contacts: { label: 'settings.page.contacts', tabs: ['contacts', 'engagement-score'] },
  'phone-numbers': { label: 'settings.page.phone', tabs: ['phone-numbers', 'phone-calls', 'phone-menus', 'call-outcomes', 'number-pools', 'call-tracking', 'phone-registration', 'texting-countries'] },
  email: { tabs: ['email', 'email-delivery'] },
  connections: { tabs: ['connections', 'social-accounts', 'review-sites', 'ad-accounts', ...Object.keys(WORK_APPS), 'own-providers'] },
  apps: { label: 'settings.page.apps', tabs: ['apps', 'marketplace'] },
  'api-keys': { label: 'settings.page.developers', tabs: ['api-keys', 'webhooks', 'developer-apps', 'scripts', 'external-tracking'] },
};

const pageOfTab = new Map(Object.entries(SETTINGS_PAGES).flatMap(([page, { tabs }]) => tabs.map((tab) => [tab, page] as const)));

export const settingsPageOf = (id: string): string => pageOfTab.get(id) ?? id;

export const settingsTabsOf = (id: string): readonly string[] => SETTINGS_PAGES[settingsPageOf(id)]?.tabs ?? [id];
