// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, EmptyState, Icon, PageHeader } from '@mados/ui';
import { createPortal } from 'react-dom';
import { Link, useParams } from '@tanstack/react-router';
import { ArrowLeftRight, BadgeCheck, Bell, Megaphone, Blocks, Bot, Braces, Building2, ChevronLeft, Clock, Code2, CreditCard, DoorClosed, Fingerprint, Hand, HardDrive, History, KeyRound, Landmark, LifeBuoy, ListChecks, LockKeyhole, Mail, Palette, PanelLeft, SearchX, ShieldCheck, ShieldHalf, SlidersHorizontal, Store, Unplug, Users, type LucideIcon, PhoneCall } from 'lucide-react';
import { AccountScriptsSection } from '../extensions/scripts-settings.tsx';
import { SendWindowsSection } from '../automation/workflows/send-windows.tsx';
import { PreferencesSection } from '../settings/preferences.tsx';
import type { ComponentType } from 'react';
import { useApp } from '../app-context.tsx';
import { useAllowed } from '../api/boot.ts';
import type { ToolName } from '../api/tools.generated.ts';
import { settingsSection } from '../areas/index.ts';
import { moduleText } from '../menu.ts';
import { SkeletonRows } from './parts.tsx';
import { SettingsNav, settingsSectionText, useSettingsList } from '../pages/settings-page.tsx';
import { useWideMenu } from '../shell/frame.tsx';
import { useSettingsMenuSlot } from '../shell/slots.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { A2pRegistrationsSection } from './a2p-registrations.tsx';
import { PhoneIntegrationSection } from './phone-integration.tsx';
import { AppsSection, MarketplaceSection } from './apps-settings.tsx';
import { ConnectedAssistantsSection, SendLimitSection } from './assistants-settings.tsx';
import { BillingSection } from './billing-settings.tsx';
import { BrandMenuSection } from './brand-menu-settings.tsx';
import { MediaStorageSection } from './media-storage-settings.tsx';
import { AnnouncementsSection } from './announcements-settings.tsx';
import { BrandsSection } from './brands-settings.tsx';
import { CompanySection } from './company-settings.tsx';
import { DeveloperAppsSection } from './developer-apps-settings.tsx';
import { CloseAccountSection } from './close-settings.tsx';
import { HandoversSection } from './handover-settings.tsx';
import { NotificationsSection } from './notification-settings.tsx';
import { OnboardingChecklistSection } from './onboarding.tsx';
import { OperatorAccessSection } from './operator-access-settings.tsx';
import { AGENCY_PRIVACY_TOOLS, PrivacySection } from './privacy-settings.tsx';
import { RelaySection, useRelaySection } from './relay-settings.tsx';
import { SecuritySection } from './security-settings.tsx';
import { SsoSection } from './sso-settings.tsx';
import { SystemEmailsSection } from './system-emails-settings.tsx';
import { ActivitySection, KeysSection, RolesSection, StaffSection } from './team-settings.tsx';
import { PaymentAccountsSection } from '../money/payments/accounts-section.tsx';

function AgencyPaymentsSection() {
  const { t } = useApp();
  return <PaymentAccountsSection description={t('agency.payments.description')} emptyDescription={t('agency.payments.empty')} />;
}

export const AGENCY_SETTINGS_GROUPS = ['you', 'account', 'team', 'messaging', 'integrations', 'data'] as const;
export type AgencySettingsGroup = (typeof AGENCY_SETTINGS_GROUPS)[number];

const GROUP_TEXT: Record<AgencySettingsGroup, MessageKey> = {
  you: 'settings.group.you',
  account: 'agency.settings.group.account',
  team: 'settings.group.team',
  messaging: 'settings.group.messaging',
  integrations: 'settings.group.integrations',
  data: 'agency.settings.group.data',
};

const FIRST_SECTION = 'brands';

export const AGENCY_SECTIONS: readonly { id: string; icon: LucideIcon; group: AgencySettingsGroup; component: ComponentType; tool?: ToolName }[] = [
  { id: 'preferences', icon: SlidersHorizontal, group: 'you', component: PreferencesSection, tool: 'session.get' },
  { id: 'notifications', icon: Bell, group: 'you', component: NotificationsSection },
  { id: 'security', icon: LockKeyhole, group: 'you', component: SecuritySection },
  { id: 'company', icon: Building2, group: 'account', component: CompanySection, tool: 'account.profile.get' },
  { id: 'brands', icon: Palette, group: 'account', component: BrandsSection },
  { id: 'brand-menu', icon: PanelLeft, group: 'account', component: BrandMenuSection, tool: 'brands.list' },
  { id: 'system-emails', icon: Mail, group: 'account', component: SystemEmailsSection, tool: 'brands.list' },
  { id: 'announcements', icon: Megaphone, group: 'account', component: AnnouncementsSection, tool: 'announcements.list' },
  { id: 'onboarding-checklist', icon: ListChecks, group: 'account', component: OnboardingChecklistSection, tool: 'brands.list' },
  { id: 'sso', icon: Fingerprint, group: 'account', component: SsoSection },
  { id: 'payment-accounts', icon: Landmark, group: 'account', component: AgencyPaymentsSection },
  { id: 'billing', icon: CreditCard, group: 'account', component: BillingSection },
  { id: 'media-storage', icon: HardDrive, group: 'account', component: MediaStorageSection, tool: 'media.usage.summary' },
  { id: 'handovers', icon: ArrowLeftRight, group: 'account', component: HandoversSection, tool: 'handovers.lock.get' },
  { id: 'close-account', icon: DoorClosed, group: 'account', component: CloseAccountSection },
  { id: 'staff', icon: Users, group: 'team', component: StaffSection },
  { id: 'roles', icon: ShieldCheck, group: 'team', component: RolesSection },
  { id: 'send-windows', icon: Clock, group: 'messaging', component: SendWindowsSection },
  { id: 'a2p-registrations', icon: BadgeCheck, group: 'messaging', component: A2pRegistrationsSection, tool: 'a2p-registrations.list' },
  { id: 'phone-integration', icon: PhoneCall, group: 'messaging', component: PhoneIntegrationSection, tool: 'phone.overview.get' },
  { id: 'relay', icon: Unplug, group: 'messaging', component: RelaySection, tool: 'relay-connection.get' },
  { id: 'api-keys', icon: KeyRound, group: 'integrations', component: KeysSection, tool: 'keys.list' },
  { id: 'developer-apps', icon: Braces, group: 'integrations', component: DeveloperAppsSection },
  { id: 'account-scripts', icon: Code2, group: 'integrations', component: AccountScriptsSection, tool: 'scripts.list' },
  { id: 'apps', icon: Blocks, group: 'integrations', component: AppsSection },
  { id: 'marketplace', icon: Store, group: 'integrations', component: MarketplaceSection },
  { id: 'connected-assistants', icon: Bot, group: 'integrations', component: ConnectedAssistantsSection },
  { id: 'send-limit', icon: Hand, group: 'integrations', component: SendLimitSection },
  { id: 'operator-access', icon: LifeBuoy, group: 'data', component: OperatorAccessSection },
  { id: 'privacy', icon: ShieldHalf, group: 'data', component: PrivacySection },
  { id: 'activity', icon: History, group: 'data', component: ActivitySection },
];

function sectionTools(section: (typeof AGENCY_SECTIONS)[number]): readonly ToolName[] {
  if (section.id === 'privacy') return AGENCY_PRIVACY_TOOLS;
  const tool = section.tool ?? settingsSection(section.id)?.tool;
  return tool ? [tool] : [];
}
const SETTINGS_TOOLS = [...new Set(AGENCY_SECTIONS.flatMap(sectionTools))];

export function isAgencySection(id: string): boolean {
  return id === 'menu-layouts' || AGENCY_SECTIONS.some((s) => s.id === id);
}

export function AgencySettingsPage() {
  const { t } = useApp();
  const slot = useSettingsMenuSlot();
  const inMenu = useWideMenu() && slot !== null;
  const { section } = useParams({ strict: false });
  const relay = useRelaySection();
  const { allowed, failed } = useAllowed(SETTINGS_TOOLS);
  const available = AGENCY_SECTIONS.filter((s) => s.id !== 'relay' || relay);
  const sections = available.filter((s) => {
    if (s.id === 'activity' && !allowed?.has('keys.list')) return false;
    return sectionTools(s).some((tool) => allowed?.has(tool));
  });
  const list = useSettingsList(sections, 'madops.agency-settings.folded');
  const open = available.find((s) => s.id === (section === 'menu-layouts' ? 'brand-menu' : section)) ?? sections.find((s) => s.id === FIRST_SECTION) ?? sections[0];
  const picked = section !== undefined;
  if (!open) {
    if (!allowed && !failed) return <div className="p-4" aria-busy="true"><SkeletonRows /></div>;
    return <EmptyState size="page" icon={SlidersHorizontal} title={t(failed ? 'agency.settings.loadFailed' : 'agency.settings.noneAvailable')} action={failed ? <Button onClick={() => window.location.reload()}>{t('shell.reload')}</Button> : null} />;
  }
  const Body = open.component;
  const nav = (
    <SettingsNav
      list={list}
      groups={AGENCY_SETTINGS_GROUPS}
      groupLabel={(group) => t(GROUP_TEXT[group])}
      open={open}
      inMenu={inMenu}
      picked={picked}
      startOpen
      testId="agency-settings"
      link={(s, body) => (
        <Link to="/agency/settings/$section" params={{ section: s.id }} data-testid={`agency-settings-nav-${s.id}`}>
          {body}
        </Link>
      )}
    />
  );
  return (
    <div className="flex min-h-full flex-col md:h-full" data-testid="agency-settings">
      {inMenu ? (
        <h2 className="sr-only">{t(settingsSectionText(open.id).name)}</h2>
      ) : (
        <PageHeader className={cn(picked && 'max-md:sr-only')} title={t(moduleText('settings').name)} description={t(moduleText('settings').description)} />
      )}
      <div className="flex min-h-0 flex-1">
        {inMenu ? createPortal(nav, slot) : nav}
        <div key={open.id} className={cn('min-w-0 flex-1 px-4 pt-4 pb-10 md:block md:overflow-y-auto md:px-6 md:pt-6', picked ? 'block' : 'hidden')} data-testid={`agency-settings-section-${open.id}`}>
          <Link to="/agency/settings" className="tap-area -ms-1 mb-3 inline-flex items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text md:hidden pointer-coarse:relative" data-testid="settings-back">
            <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
            {t('settings.all')}
          </Link>
          {list.shown.length === 0 && list.query ? <EmptyState icon={SearchX} title={t('settings.searchEmpty')} /> : <Body />}
        </div>
      </div>
    </div>
  );
}
