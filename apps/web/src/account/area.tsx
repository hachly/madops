// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ArrowLeftRight, Bell, Blocks, Bot, Braces, Cable, Building2, Camera, Code2, CreditCard, DoorClosed, FileInput, Fingerprint, Hand, History, KeyRound, LifeBuoy, ListChecks, LockKeyhole, Palette, ShieldCheck, ShieldHalf, SlidersHorizontal, Store, Users, UsersRound, Wallet, Webhook } from 'lucide-react';
import { createElement } from 'react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area, SettingsSection } from '../areas/types.ts';
import { WORK_APPS, type WorkApp } from './work-apps.ts';

const workAppPage = (id: WorkApp['id']): Pick<SettingsSection, 'icon' | 'tool' | 'component'> => {
  const app = WORK_APPS[id];
  const component = lazyPart(async () => {
    const { WorkAppSection } = await import('./work-app-settings.tsx');
    return () => createElement(WorkAppSection, { app });
  });
  return { icon: app.icon, tool: `${id}.connections.list`, component };
};

export const clientBillingSection: SettingsSection = {
  id: 'billing', group: 'business', icon: CreditCard, needsApi: true, tool: 'client-plans.subscription.get',
  component: lazyPart(async () => (await import('./client-plan-billing.tsx')).ClientPlanBilling),
};

export const clientHandoverSection: SettingsSection = {
  id: 'handover', group: 'business', icon: ArrowLeftRight, needsApi: true, tool: 'handovers.start',
  component: lazyPart(async () => (await import('./handover-settings.tsx')).ClientHandoverSection),
};

export const area: Area = {
  settings: [
    { id: 'preferences', group: 'you', icon: SlidersHorizontal, needsApi: false, tool: 'users.preferences.set', component: lazyPart(async () => (await import('../settings/preferences.tsx')).PreferencesSection) },
    { id: 'notifications', group: 'you', icon: Bell, needsApi: true, tool: 'notifications.preferences.get', component: lazyPart(async () => (await import('./notification-settings.tsx')).NotificationsSection) },
    { id: 'security', group: 'you', icon: LockKeyhole, needsApi: true, tool: 'auth.mfa.list', component: lazyPart(async () => (await import('./security-settings.tsx')).SecuritySection) },
    { id: 'business-profile', group: 'business', icon: Building2, needsApi: true, tool: 'clients.get', component: lazyPart(async () => (await import('./business-profile.tsx')).BusinessProfileSection) },
    { id: 'staff', group: 'business', icon: Users, needsApi: true, tool: 'users.list', component: lazyPart(async () => (await import('./team-settings.tsx')).StaffSection) },
    { id: 'roles', group: 'business', icon: ShieldCheck, needsApi: true, tool: 'roles.list', component: lazyPart(async () => (await import('./team-settings.tsx')).RolesSection) },
    { id: 'privacy', group: 'business', icon: ShieldHalf, needsApi: true, tool: 'retention.get', component: lazyPart(async () => (await import('./privacy-settings.tsx')).PrivacySection) },
    { id: 'imports', group: 'business', icon: FileInput, needsApi: true, tool: 'imports.list', component: lazyPart(async () => (await import('./imports-settings.tsx')).ImportsSection) },
    { id: 'activity', group: 'business', icon: History, needsApi: true, tool: 'activity-log.export', component: lazyPart(async () => (await import('./team-settings.tsx')).ActivitySection) },
    { id: 'operator-access', group: 'business', icon: LifeBuoy, needsApi: true, tool: 'operator-access.list', component: lazyPart(async () => (await import('./operator-access-settings.tsx')).OperatorAccessSection) },
    { id: 'connections', group: 'integrations', icon: Cable, needsApi: true, tool: 'channel-accounts.list', component: lazyPart(async () => (await import('./connections-overview.tsx')).ConnectionsSection) },
    { id: 'slack', group: 'integrations', needsApi: true, ...workAppPage('slack') },
    { id: 'sentry', group: 'integrations', needsApi: true, ...workAppPage('sentry') },
    { id: 'linear', group: 'integrations', needsApi: true, ...workAppPage('linear') },
    { id: 'notion', group: 'integrations', needsApi: true, ...workAppPage('notion') },
    { id: 'discord', group: 'integrations', needsApi: true, ...workAppPage('discord') },
    { id: 'asana', group: 'integrations', needsApi: true, ...workAppPage('asana') },
    { id: 'basecamp', group: 'integrations', needsApi: true, ...workAppPage('basecamp') },
    { id: 'connected-assistants', group: 'integrations', icon: Bot, needsApi: true, tool: 'grants.list', component: lazyPart(async () => (await import('./assistants-settings.tsx')).ConnectedAssistantsSection) },
    { id: 'send-limit', group: 'integrations', icon: Hand, needsApi: true, tool: 'send-limits.get', component: lazyPart(async () => (await import('./assistants-settings.tsx')).SendLimitSection) },
    { id: 'apps', group: 'integrations', icon: Blocks, needsApi: true, tool: 'apps.list', component: lazyPart(async () => (await import('./apps-settings.tsx')).AppsSection) },
    { id: 'marketplace', group: 'integrations', icon: Store, needsApi: true, tool: 'marketplace.apps.list', component: lazyPart(async () => (await import('./apps-settings.tsx')).MarketplaceSection) },
    { id: 'api-keys', group: 'integrations', icon: KeyRound, needsApi: true, tool: 'keys.list', component: lazyPart(async () => (await import('./team-settings.tsx')).KeysSection) },
    { id: 'webhooks', group: 'integrations', icon: Webhook, needsApi: true, tool: 'webhooks.subscriptions.list', component: lazyPart(async () => (await import('./webhooks-settings.tsx')).WebhooksSection) },
    { id: 'developer-apps', group: 'integrations', icon: Braces, needsApi: true, tool: 'developer-apps.list', component: lazyPart(async () => (await import('./developer-apps-settings.tsx')).DeveloperAppsSection) },
    { id: 'scripts', group: 'integrations', icon: Code2, needsApi: true, tool: 'scripts.list', component: lazyPart(async () => (await import('../extensions/scripts-settings.tsx')).SubAccountScriptsSection) },
    { id: 'billing', group: 'agency', icon: CreditCard, needsApi: true, tool: 'billing.get', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./billing-settings.tsx')).BillingSection)) },
    { id: 'brands', group: 'agency', agencyOnly: true, icon: Palette, needsApi: true, tool: 'brands.list', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./brands-settings.tsx')).BrandsSection)) },
    { id: 'sso', group: 'agency', icon: Fingerprint, needsApi: true, tool: 'auth.sso.list', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./sso-settings.tsx')).SsoSection)) },
    { id: 'onboarding-checklist', group: 'agency', agencyOnly: true, icon: ListChecks, needsApi: true, tool: 'onboarding-checklists.get', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./onboarding.tsx')).OnboardingChecklistSection)) },
    { id: 'agency-staff', group: 'agency', agencyOnly: true, icon: UsersRound, needsApi: true, tool: 'users.list', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./team-settings.tsx')).StaffSection)) },
    { id: 'agency-switch', group: 'agency', singleOnly: true, icon: Building2, needsApi: true, tool: 'accounts.agency.switch', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./agency-switch.tsx')).AgencySwitchSection)) },
    { id: 'handovers', group: 'agency', agencyOnly: true, icon: ArrowLeftRight, needsApi: true, tool: 'handovers.list', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./handover-settings.tsx')).HandoversSection)) },
    { id: 'close-account', group: 'agency', icon: DoorClosed, needsApi: true, tool: 'accounts.close', component: lazyPart(async () => (await import('./team-settings.tsx')).accountOnly((await import('./close-settings.tsx')).CloseAccountSection)) },
  ],
  commands: [
    { id: 'wallet', path: 'wallet', label: 'area.wallet', keywords: 'area.wallet.keywords', icon: Wallet },
    { id: 'top-up', path: 'wallet?topUp=1', label: 'area.topUp', keywords: 'area.topUp.keywords', icon: Wallet },
    { id: 'snapshots', path: 'snapshots', label: 'area.snapshots', keywords: 'area.snapshots.keywords', icon: Camera },
  ],
};
