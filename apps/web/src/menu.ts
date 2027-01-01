// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Bot,
  Boxes,
  Building,
  BriefcaseBusiness,
  Contact,
  AppWindow,
  ShoppingCart,
  Calendar,
  ChartColumn,
  CreditCard,
  GraduationCap,
  Globe,
  LayoutDashboard,
  Images,
  ListChecks,
  Megaphone,
  MessagesSquare,
  Settings,
  Star,
  Store,
  Target,
  Users,
  Workflow,
  type LucideIcon,
} from 'lucide-react';
import type { ToolName, ToolOutput } from './api/tools.generated.ts';
import { linkTools } from './api/shell-tools.ts';
import type { MessageKey } from './i18n/translator.ts';

export { moduleTools } from './api/shell-tools.ts';

export const menuGroups = [
  { id: 'work', modules: ['home', 'conversations', 'calendars', 'contacts', 'companies', 'opportunities', 'tasks', 'payments'] },
  { id: 'grow', modules: ['ai-agents', 'marketing', 'automation', 'sites', 'memberships', 'reputation', 'reporting'] },
] as const;

export const menuLinks = [
  { id: 'custom-objects', after: 'calendars', path: 'objects', label: 'crm.objects.title', icon: Boxes, tool: linkTools.objects },
  { id: 'media', after: 'memberships', path: 'media', label: 'money.command.media', icon: Images, tool: linkTools.media },
  { id: 'marketplace', after: 'reporting', path: 'settings/marketplace', label: 'settings.section.marketplace', icon: Store, tool: linkTools.marketplace },
] as const satisfies readonly { id: string; after: ModuleId; path: string; label: MessageKey; icon: LucideIcon; tool: ToolName }[];

export const brandMenuKeys: readonly { key: string; label: string; shows: ModuleId | (typeof menuLinks)[number]['id'] | null }[] = [
  { key: 'dashboard', label: 'Dashboard', shows: 'home' },
  { key: 'conversations', label: 'Conversations', shows: 'conversations' },
  { key: 'calendars', label: 'Calendars', shows: 'calendars' },
  { key: 'contacts', label: 'Contacts', shows: 'contacts' },
  { key: 'companies', label: 'Companies', shows: 'companies' },
  { key: 'opportunities', label: 'Opportunities', shows: 'opportunities' },
  { key: 'tasks', label: 'Tasks', shows: 'tasks' },
  { key: 'projects', label: 'Projects', shows: null },
  { key: 'custom-objects', label: 'Custom Objects', shows: 'custom-objects' },
  { key: 'payments', label: 'Payments', shows: 'payments' },
  { key: 'phone', label: 'Phone', shows: null },
  { key: 'email', label: 'Email Marketing', shows: null },
  { key: 'marketing', label: 'Marketing', shows: 'marketing' },
  { key: 'workflows', label: 'Workflows', shows: 'automation' },
  { key: 'sites', label: 'Sites', shows: 'sites' },
  { key: 'memberships', label: 'Memberships', shows: 'memberships' },
  { key: 'reputation', label: 'Reputation', shows: 'reputation' },
  { key: 'reporting', label: 'Reporting', shows: 'reporting' },
  { key: 'ai', label: 'AI Agents', shows: 'ai-agents' },
  { key: 'media', label: 'Media Storage', shows: 'media' },
];

export type LayoutEntries = NonNullable<ToolOutput<'menu.layout.get'>['layout']>['entries'];
export type LayoutEntry = LayoutEntries[number];

export const DEFAULT_LAYOUT: LayoutEntries = [
  { type: 'item', key: 'home', hidden: false },
  { type: 'item', key: 'conversations', hidden: false },
  { type: 'group', id: 'crm', label: 'CRM', hidden: false, items: ['contacts', 'companies', 'opportunities', 'tasks', 'calendars', 'custom-objects'].map((key) => ({ key, hidden: false })) },
  { type: 'group', id: 'ai', label: 'AI', hidden: false, items: [{ key: 'ai-agents', hidden: false }] },
  { type: 'group', id: 'automation', label: 'Automation', hidden: false, items: [{ key: 'automation', hidden: false }] },
  { type: 'group', id: 'marketing', label: 'Marketing', hidden: false, items: [{ key: 'marketing', hidden: false }] },
  { type: 'item', key: 'reputation', hidden: false },
  { type: 'group', id: 'sites', label: 'Sites', hidden: false, items: [{ key: 'sites', hidden: false }] },
  { type: 'item', key: 'media', hidden: false },
  { type: 'group', id: 'reporting', label: 'Reporting', hidden: false, items: [{ key: 'reporting', hidden: false }] },
  { type: 'group', id: 'commerce', label: 'Commerce', hidden: false, items: [{ key: 'payments', hidden: false }] },
  { type: 'group', id: 'client-apps', label: 'Memberships', hidden: false, items: [{ key: 'memberships', hidden: false }] },
  { type: 'item', key: 'marketplace', hidden: false },
];

export const DEFAULT_GROUPS: Readonly<Record<string, { label: MessageKey; icon: LucideIcon }>> = {
  crm: { label: 'menu.group.crm', icon: Contact },
  ai: { label: 'menu.group.ai', icon: Bot },
  automation: { label: 'menu.group.automation', icon: Workflow },
  marketing: { label: 'menu.group.marketing', icon: Megaphone },
  sites: { label: 'menu.group.sites', icon: Globe },
  reporting: { label: 'menu.group.reporting', icon: ChartColumn },
  commerce: { label: 'menu.group.commerce', icon: ShoppingCart },
  'client-apps': { label: 'menu.group.client-apps', icon: AppWindow },
};
const OLD_LABELS: Readonly<Record<string, string>> = { 'client-apps': 'Client Apps' };
export const hasDefaultLabel = (id: string, label: string): boolean => label === OLD_LABELS[id] || DEFAULT_LAYOUT.some((e) => e.type === 'group' && e.id === id && e.label === label);
export const OTHER_GROUP_ICON: LucideIcon = BriefcaseBusiness;
export type ModuleId = (typeof menuGroups)[number]['modules'][number] | 'settings';

export const moduleIds: readonly ModuleId[] = [...menuGroups.flatMap((g) => g.modules), 'settings'];

export const moduleIcons: Record<ModuleId, LucideIcon> = {
  home: LayoutDashboard,
  conversations: MessagesSquare,
  calendars: Calendar,
  tasks: ListChecks,
  contacts: Users,
  companies: Building,
  opportunities: Target,
  marketing: Megaphone,
  sites: Globe,
  memberships: GraduationCap,
  reputation: Star,
  automation: Workflow,
  'ai-agents': Bot,
  payments: CreditCard,
  reporting: ChartColumn,
  settings: Settings,
};

export function isModuleId(value: string): value is ModuleId {
  return (moduleIds as readonly string[]).includes(value);
}

export const moduleText = (module: ModuleId) =>
  ({
    name: `module.${module}`,
    keywords: `module.${module}.keywords`,
  }) as { name: MessageKey; keywords: MessageKey };

export const PREVIEW_SUB_ACCOUNT: string | null = import.meta.env.DEV || import.meta.env.MODE === 'test' ? 'preview' : null;
