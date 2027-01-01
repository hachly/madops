// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, CommandMenu, EmptyState, NavGroup, NavItem, NavItemBody, Notice, TooltipProvider, rankCommands, shortcutLabel } from '@mados/ui';
import { Link, Outlet, useNavigate, useRouterState } from '@tanstack/react-router';
import { Building2, Camera, Handshake, ChartColumn, CreditCard, FileBarChart, Layers, LayoutTemplate, LayoutDashboard, LogOut, Moon, Package, Pause, Settings, Share2, Workflow, ShieldAlert, Sun, Wallet, type LucideIcon } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { readSession, subAccountRef } from '../api/session.ts';
import { RELAY_SETUP_FLAG, useRelaySection } from './relay-settings.tsx';
import { ApiProvider, useApi, useSession, useToolQuery, useNamedToolQuery } from '../api/api-context.tsx';
import { keepSession, useBootSession } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { deviceTimeZone } from '../i18n/format.ts';
import { isNamedTimeZone } from '@mados/shared/local-time';
import { deviceCountry } from './device-place.ts';
import { keywords } from '../i18n/translator.ts';
import { settingsSection } from '../areas/index.ts';
import { useShownCommands, useShownSections } from '../areas/shown-sections.tsx';
import { settingsSectionText } from '../areas/types.ts';
import { isModuleId, moduleIcons, moduleIds, moduleText } from '../menu.ts';
import type { ToolName } from '../api/tools.generated.ts';
import { useAllowed } from '../api/boot.ts';
import { pageTitle } from '../index.ts';
import { AnnouncementBanners } from './announcement-banners.tsx';
import { ConfirmEmailBanner } from './confirm-email-banner.tsx';
import { BrandLook } from '../shell/brand-look.tsx';
import type { ShellCommand } from '../shell/commands.ts';
import { BootRead, byRecent, touchRecent, useAccountStaff, useMenuCollapsed } from '../shell/scope.tsx';
import { deviceIsApple, SHORTCUTS, shortcutFor } from '../shell/shortcuts.ts';
import { ToastProvider } from '../shell/toasts.tsx';
import { CommunityLink } from '../shell/community.tsx';
import { MenuSearch, ShellFrame, useFrameMenu, useWideMenu } from '../shell/frame.tsx';
import { PageNeeds, ParkedFromBoot } from '../shell/parked.tsx';
import { SettingsMenu } from '../shell/sidebar.tsx';
import { ShellSlotsProvider } from '../shell/slots.tsx';
import { SubAccountSwitcher } from '../shell/switcher.tsx';
import { PreferencesSync } from '../shell/preferences-sync.tsx';
import { shownTheme } from '../preferences.ts';
import { TopBar } from '../shell/top-bar.tsx';
import { WalletBalance } from '../shell/wallet-balance.tsx';
import { BILLING_HREF, CHOOSE_PLAN_HREF } from './billing-settings.tsx';
import { ClosedAccount } from './close-settings.tsx';
import { OfferBanner } from './offer-banner.tsx';
import { AppLink, SkeletonRows } from './parts.tsx';
import { mayShow, useMay } from '../shared/may.tsx';

export const AGENCY_PAGES = [
  { id: 'dashboard', path: '/agency', icon: LayoutDashboard },
  { id: 'plans', path: '/agency/plans', icon: Package },
  { id: 'clients', path: '/agency/sub-accounts', icon: Building2 },
  { id: 'workflows', path: '/agency/workflows', icon: Workflow },
  { id: 'snapshots', path: '/agency/snapshots', icon: Camera },
  { id: 'templates', path: '/agency/templates', icon: LayoutTemplate },
  { id: 'reselling', path: '/agency/reselling', icon: Layers },
  { id: 'rebilling', path: '/agency/rebilling', icon: ChartColumn },
  { id: 'shared-items', path: '/agency/shared-items', icon: Share2 },
  { id: 'wallet', path: '/agency/wallet', icon: Wallet },
  { id: 'partners', path: '/agency/partners', icon: Handshake },
  { id: 'reports', path: '/agency/reports', icon: FileBarChart },
  { id: 'settings', path: '/agency/settings', icon: Settings },
] as const;

const AGENCY_GROUPS: readonly { id: string; label: MessageKey | null; pages: readonly AgencyPageId[] }[] = [
  { id: 'home', label: null, pages: ['dashboard'] },
  { id: 'accounts', label: 'agency.group.accounts', pages: ['clients', 'workflows', 'snapshots', 'templates', 'shared-items', 'reports'] },
  { id: 'saas', label: 'agency.group.saas', pages: ['plans', 'reselling', 'rebilling', 'wallet', 'partners'] },
];

const PAGE_TOOLS = {
  plans: 'client-plans.list',
  snapshots: 'snapshots.list',
  templates: 'templates.list',
  workflows: 'workflows.list',
  reselling: 'reselling.products.list',
  rebilling: 'rebilling.list',
  'shared-items': 'shared-items.list',
  wallet: 'wallet.get',
  reports: 'reports.list',
} as const;
const NAVIGATION_TOOLS = [...Object.values(PAGE_TOOLS), 'clients.create', 'wallet.topups.create', 'billing.get', 'billing.subscription.start'];

export type AgencyPageId = (typeof AGENCY_PAGES)[number]['id'];

export const agencyText = (id: AgencyPageId) => ({ name: `agency.nav.${id}` as MessageKey, keywords: `agency.nav.${id}.keywords` as MessageKey });

function pageOf(pathname: string): AgencyPageId {
  const found = [...AGENCY_PAGES].sort((a, b) => b.path.length - a.path.length).find((p) => pathname === p.path || pathname.startsWith(`${p.path}/`));
  return found?.id ?? 'dashboard';
}

export function AgencyShell() {
  const { session } = useSession();
  if (!session) return null;
  return (
    <TooltipProvider delayDuration={400}>
      <ApiProvider session={session} subAccountId={null}>
        <ToastProvider>
          <BootRead syncSession />
          <PreferencesSync />
          <BrandLook>
            <ShellSlotsProvider>
              <ParkedFromBoot>
                <AgencyFrame />
              </ParkedFromBoot>
            </ShellSlotsProvider>
          </BrandLook>
        </ToastProvider>
      </ApiProvider>
    </TooltipProvider>
  );
}

function AgencyFrame() {
  const { t, brand, prefs, setPrefs } = useApp();
  const { session, setSession } = useSession();
  const navigate = useNavigate();
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const current = pageOf(pathname);
  useEffect(() => {
    try {
      if (window.localStorage.getItem(RELAY_SETUP_FLAG) === null) return;
      window.localStorage.removeItem(RELAY_SETUP_FLAG);
    } catch {
      return;
    }
    if (!window.location.pathname.startsWith('/agency/settings/relay')) void navigate({ to: '/agency/settings/$section', params: { section: 'relay' } });
  }, [navigate]);
  const apple = useMemo(deviceIsApple, []);
  const staff = useAccountStaff();
  const pageMay = useMay(NAVIGATION_TOOLS, { failedIsNone: true });
  const clients = useToolQuery('clients.list', staff === false ? { limit: 1 } : null);
  const billing = useToolQuery('billing.get', staff === false ? {} : null);
  const accountState = useToolQuery('accounts.state.get', staff === false ? {} : null);
  const closedAt = staff === false ? (accountState.data?.closedAt ?? null) : null;
  const closedStanding = staff === false && closedAt === null && clients.error?.body.standing?.kind === 'account-closed';
  const closedToStaff = closedStanding && accountState.error !== null;
  const closedUnread = closedStanding && accountState.data === undefined && accountState.error === null;
  const suspended = staff === false && billing.data?.suspended === true;
  const stopped = clients.error?.body.standing === undefined ? undefined : clients.error.body;
  const onBilling = pathname.startsWith(BILLING_HREF);
  const lifted = staff === false && billing.data?.suspended === false;
  const refreshClients = clients.refresh;
  useEffect(() => {
    if (lifted) void refreshClients();
  }, [lifted, refreshClients]);
  const reopened = staff === false && accountState.data !== undefined && accountState.data.closedAt === null;
  useEffect(() => {
    if (reopened) void refreshClients();
  }, [reopened, refreshClients]);
  const me = useBootSession();
  const agencyName = me.data?.account.name ?? session?.account?.name ?? t('shell.subAccount.agency');
  const api = useApi();
  const fresh = me.data?.subAccounts;
  const singleKind = me.data?.account.kind === 'single-business';
  useEffect(() => {
    if (!fresh || singleKind) return;
    const stored = readSession();
    if (!stored) return;
    const next = fresh.map(subAccountRef);
    const same = JSON.stringify(next) === JSON.stringify(stored.subAccounts);
    if (!same) setSession({ ...stored, subAccounts: next });
  }, [fresh, singleKind, setSession]);
  const single = me.data?.account.kind === 'single-business';
  const partner = useNamedToolQuery<{ visible: boolean; cloudAvailable?: boolean }>('partners.access', !single && (staff === true || suspended) ? {} : null);
  const partnerVisible = (partner.data?.visible === true || partner.data?.cloudAvailable === true) && !partner.error;
  const section = /^\/agency\/settings\/([a-z0-9-]+)/.exec(pathname)?.[1];
  const target = section !== undefined && settingsSection(section) && settingsSection(section)?.agencyOnly !== true ? section : pathname.startsWith('/agency/settings') ? 'billing' : null;
  const twin = /^\/agency\/(wallet|snapshots|approvals)\/?$/.exec(pathname)?.[1];
  const searchStr = useRouterState({ select: (state) => state.location.searchStr });
  const making = useRef(false);
  const [makeFailed, setMakeFailed] = useState<string | null>(null);
  const plansFirst = useToolQuery('billing.get', single && staff === true ? {} : null);
  const billingFirst = plansFirst.data?.mustStartPlan === true;
  const billingKnown = !single || staff !== true || plansFirst.data !== undefined || plansFirst.error !== null;
  const own = single ? fresh?.[0]?.id : undefined;
  useEffect(() => {
    if (!single || makeFailed !== null || !session || !me.data || !pathname.startsWith('/agency') || !billingKnown) return;
    if (billingFirst && !own) {
      if (!pathname.startsWith('/agency/settings/billing')) void navigate({ href: '/agency/settings/billing?plans=1', replace: true });
      return;
    }
    if (own) {
      touchRecent(session.userId, own);
      if (target) void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId: own, section: target }, replace: true });
      else if (twin) void navigate({ href: `/s/${own}/${twin}${searchStr}`, replace: true });
      else void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: own, module: 'home' }, replace: true });
      return;
    }
    if (staff !== true) return;
    if (making.current) return;
    making.current = true;
    const { name } = me.data.account;
    void (async () => {
      try {
        if ((await api.call('handovers.offered', {})).offers.length > 0) {
          void navigate({ to: '/handover', search: {}, replace: true });
          return;
        }
        const country = deviceCountry();
        const accountZone = await api.call('settings.get', { key: 'general.time-zone' });
        const zone = accountZone.source === 'account' ? String(accountZone.value) : deviceTimeZone();
        const made = await api.call('clients.create', { name, ...(isNamedTimeZone(zone) ? { timeZone: zone } : {}), ...(country ? { country } : {}) });
        const fresh = await api.call('session.get', {});
        keepSession(api.cache, fresh);
        setSession({ ...session, subAccounts: fresh.subAccounts.map(subAccountRef) });
        touchRecent(session.userId, made.id);
        void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: made.id, module: 'home' }, replace: true });
      } catch (error) {
        setMakeFailed(error instanceof Error ? error.message : String(error));
      }
    })();
  }, [single, makeFailed, staff, pathname, target, twin, searchStr, own, session, me.data, api, navigate, setSession, billingFirst, billingKnown]);
  const [collapsed, setCollapsed] = useMenuCollapsed(session?.userId ?? null, false);
  const frame = useFrameMenu(collapsed, setCollapsed);
  const wide = useWideMenu();
  const [searchOpen, setSearchOpen] = useState(false);
  const [settingsList, setSettingsList] = useState<readonly { id: string; icon: LucideIcon; tools: readonly ToolName[] }[] | null>(null);
  useEffect(() => {
    if (!searchOpen || settingsList) return;
    void import('./agency-settings.tsx').then((m) => setSettingsList(m.AGENCY_SECTIONS.map((s) => ({ id: s.id, icon: s.icon, tools: m.sectionTools(s) }))));
  }, [searchOpen, settingsList]);
  const settingsMay = useAllowed(settingsList && staff === true ? [...new Set(settingsList.flatMap((s) => s.tools))] : null).allowed;
  const relayShown = useRelaySection(searchOpen && settingsMay?.has('relay-connection.get') === true);
  const screen = t(agencyText(current).name);

  useEffect(() => {
    document.title = pageTitle(screen, brand.name);
  }, [screen, brand.name]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (shortcutFor(event, apple) !== 'search') return;
      event.preventDefault();
      setSearchOpen((open) => !open);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [apple]);

  const signOut = () => {
    void navigate({ to: '/sign-in' });
    setSession(null);
  };
  const openClient = (id: string) => {
    if (session) touchRecent(session.userId, id);
    void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: id, module: 'home' } });
  };

  const recentSub = session && searchOpen ? byRecent(session.userId, session.subAccounts)[0] : undefined;
  const [subCommands, setSubCommands] = useState<{ subAccountId: string; items: readonly ShellCommand[] } | null>(null);
  const [query, setQuery] = useState('');
  const inSubAccount = useMemo(() => (recentSub && subCommands?.subAccountId === recentSub.id && query.trim() ? rankCommands(subCommands.items, query) : []), [recentSub, subCommands, query]);
  const shownPage = (p: (typeof AGENCY_PAGES)[number]) => p.id === 'partners' ? partnerVisible : !(p.id in PAGE_TOOLS) || mayShow(pageMay.may, PAGE_TOOLS[p.id as keyof typeof PAGE_TOOLS]);
  const commands = useMemo<ShellCommand[]>(
    () => [
      ...AGENCY_PAGES.filter(shownPage).map((p) => ({ id: `agency-${p.id}`, label: t(agencyText(p.id).name), keywords: keywords(t(agencyText(p.id).keywords)), icon: p.icon, hint: agencyName, run: () => void navigate({ href: p.path }) })),
      ...(pageMay.may?.has('clients.create') ? [{ id: 'agency-create', label: t('agency.clients.create'), keywords: keywords(t('agency.clients.create.keywords')), icon: Building2, run: () => void navigate({ href: '/agency/sub-accounts?create=1' }) }] : []),
      ...(pageMay.may?.has('wallet.get') && pageMay.may.has('wallet.topups.create') ? [{ id: 'agency-top-up', label: t('wallet.topUp.title'), keywords: keywords(t('wallet.topUp.keywords')), icon: CreditCard, run: () => void navigate({ href: '/agency/wallet?topUp=1' }) }] : []),
      ...(pageMay.may?.has('billing.get') ? [{ id: 'agency-billing', label: t('settings.section.billing'), keywords: keywords(t('settings.section.billing.keywords')), icon: CreditCard, hint: agencyName, run: () => void navigate({ href: BILLING_HREF }) }] : []),
      ...(pageMay.may?.has('billing.get') && pageMay.may.has('billing.subscription.start') ? [{ id: 'agency-choose-plan', label: t('account.billing.choose'), keywords: keywords(t('account.billing.choose.keywords')), icon: CreditCard, run: () => void navigate({ href: CHOOSE_PLAN_HREF }) }] : []),
      ...(settingsList ?? [])
        .filter((s) => s.tools.some((tool) => settingsMay?.has(tool)) && (s.id !== 'activity' || settingsMay?.has('keys.list')) && (s.id !== 'relay' || relayShown))
        .map((s) => ({ id: `agency-settings-${s.id}`, section: t('shell.search.section.settings'), label: t(settingsSectionText(s.id).name), keywords: keywords(t(settingsSectionText(s.id).keywords)), icon: s.icon, run: () => void navigate({ to: '/agency/settings/$section', params: { section: s.id } }) })),
      ...(session?.subAccounts ?? []).map((sub) => ({ id: `switch-${sub.id}`, label: t('shell.command.switchTo', { name: sub.name }), keywords: [sub.name], icon: Building2, run: () => openClient(sub.id) })),
      { id: 'action-theme', label: shownTheme(prefs.theme) === 'dark' ? t('shell.command.light') : t('shell.command.dark'), keywords: keywords(t('shell.command.theme.keywords')), icon: shownTheme(prefs.theme) === 'dark' ? Sun : Moon, run: () => setPrefs({ theme: shownTheme(prefs.theme) === 'dark' ? 'light' : 'dark' }) },
      { id: 'action-sign-out', label: t('shell.account.signOut'), keywords: keywords(t('shell.account.signOut.keywords')), icon: LogOut, run: signOut },
    ],
    [t, agencyName, navigate, session, prefs.theme, setPrefs, pageMay.may, settingsList, settingsMay, relayShown, partnerVisible],
  );

  return (
    <>
      {staff === true ? pageMay.probe : null}
      <ShellFrame
        state={frame}
        testId="agency-view"
        menuLabel={t('agency.nav.label')}
        menuTop={
          <>
            <SubAccountSwitcher currentId={null} label={agencyName} onSwitch={openClient} />
            <MenuSearch onSearch={() => setSearchOpen(true)} shortcut={shortcutLabel(SHORTCUTS.search, apple)} apple={apple} />
          </>
        }
        menu={
          suspended || single ? (
            <nav aria-label={t('agency.nav.label')} className="flex min-h-0 flex-1 flex-col gap-px overflow-y-auto px-2 pb-2">
              <NavGroup>
                <NavItem asChild current={onBilling} icon={CreditCard} label={t('settings.section.billing')}>
                  <Link to="/agency/settings/$section" params={{ section: 'billing' }} data-agency-page="billing">
                    <NavItemBody icon={CreditCard} label={t('settings.section.billing')} />
                  </Link>
                </NavItem>
                {!single && partnerVisible && (
                  <NavItem asChild current={current === 'partners'} icon={Handshake} label={t('agency.nav.partners')}>
                    <Link to="/agency/partners" data-agency-page="partners">
                      <NavItemBody icon={Handshake} label={t('agency.nav.partners')} />
                    </Link>
                  </NavItem>
                )}
              </NavGroup>
            </nav>
          ) : staff !== true ? null : current === 'settings' && wide && !frame.collapsed ? (
            <SettingsMenu backHref="/agency" label={t('agency.nav.label')} />
          ) : (
            <nav aria-label={t('agency.nav.label')} className="flex min-h-0 flex-1 flex-col">
              <div className="flex min-h-0 flex-1 flex-col scrollbar-quiet overflow-y-auto px-2 pb-2" data-testid="menu-scroll">
                {AGENCY_GROUPS.map((group) => (
                  <NavGroup key={group.id} className="gap-px" data-agency-group={group.id} {...(group.label ? { label: t(group.label) } : {})}>
                    {group.pages.flatMap((id) => AGENCY_PAGES.filter((p) => p.id === id && shownPage(p))).map((p) => (
                      <NavItem key={p.id} asChild current={current === p.id} icon={p.icon} label={t(agencyText(p.id).name)}>
                        <Link to={p.path} activeOptions={{ exact: p.id === 'dashboard' }} data-agency-page={p.id}>
                          <NavItemBody icon={p.icon} label={t(agencyText(p.id).name)} />
                        </Link>
                      </NavItem>
                    ))}
                  </NavGroup>
                ))}
              </div>
              <div className="flex shrink-0 flex-col border-t border-border px-2 py-1.5" data-testid="menu-foot">
                <CommunityLink />
                <NavItem asChild current={current === 'settings'} icon={Settings} label={t(agencyText('settings').name)}>
                  <Link to="/agency/settings" data-agency-page="settings">
                    <NavItemBody icon={Settings} label={t(agencyText('settings').name)} />
                  </Link>
                </NavItem>
              </div>
            </nav>
          )
        }
        frameTitle={t(agencyText(current).name)}
        topBar={
          <TopBar
            title={t(agencyText(current).name)}
            {...(session ? { account: { userName: session.userName, onSignOut: signOut } } : {})}
            live={staff === true}
            wholeAccount
            apple={apple}
            assistantOpen={false}
            onSearch={() => setSearchOpen(true)}
            onToggleMenu={frame.toggle}
            {...(staff === true ? { extra: <WalletBalance subAccountId={null} /> } : {})}
          />
        }
      >
        {single && billingFirst && onBilling ? (
          <Outlet />
        ) : single && makeFailed === null ? (
          <div className="px-4 py-5 md:px-6" data-testid="single-business-opening">
            <SkeletonRows rows={5} />
          </div>
        ) : closedAt !== null ? (
          onBilling ? (
            <Outlet />
          ) : (
            <ClosedAccount closedAt={closedAt} purgeAt={accountState.data?.purgeAt ?? null} />
          )
        ) : closedToStaff ? (
          <ClosedToStaff message={clients.error?.message ?? ''} />
        ) : closedUnread ? (
          <div className="px-4 py-5 md:px-6">
            <SkeletonRows rows={5} />
          </div>
        ) : suspended ? (
          onBilling || (current === 'partners' && partnerVisible) ? (
            <Outlet />
          ) : (
            <Suspended message={clients.error?.message ?? ''} />
          )
        ) : staff === false && stopped !== undefined ? (
          <EmptyState size="page" icon={Pause} title={stopped.standing?.kind === 'account-suspended' ? t('account.billing.standing.suspended') : stopped.message} data-testid="stopped-page" />
        ) : staff === false ? (
          <EmptyState size="page" icon={ShieldAlert} title={t('agency.forbidden.title')} description={t('agency.forbidden.description')} />
        ) : staff === null ? (
          <div className="px-4 py-5 md:px-6">
            <SkeletonRows rows={5} />
          </div>
        ) : (
          <>
            {single && makeFailed !== null ? <Notice tone="danger" className="mx-4 mt-4 md:mx-6" title={t('agency.single.notMade')} description={makeFailed} data-testid="single-business-not-made" /> : null}
            <ConfirmEmailBanner />
            <OfferBanner />
            <AnnouncementBanners subAccountId={null} />
            <PageNeeds tools={current in PAGE_TOOLS ? [PAGE_TOOLS[current as keyof typeof PAGE_TOOLS]] : []} name={screen}>
              <Outlet />
            </PageNeeds>
          </>
        )}
      </ShellFrame>
      {recentSub && session ? (
        <ApiProvider session={session} subAccountId={recentSub.id}>
          <SubAccountCommands subAccountId={recentSub.id} name={recentSub.name} onItems={setSubCommands} />
        </ApiProvider>
      ) : null}
      <CommandMenu
        open={searchOpen}
        onOpenChange={(open) => {
          setSearchOpen(open);
          if (!open) setQuery('');
        }}
        items={commands}
        onSelect={(item) => item.run()}
        onQueryChange={setQuery}
        found={inSubAccount}
        text={{ title: t('shell.search.title'), placeholder: t('agency.search.placeholder'), empty: t('shell.search.empty') }}
      />
    </>
  );
}

function SubAccountCommands({ subAccountId, name, onItems }: { subAccountId: string; name: string; onItems: (found: { subAccountId: string; items: readonly ShellCommand[] }) => void }): ReactNode {
  const { t } = useApp();
  const { session } = useSession();
  const navigate = useNavigate();
  const { shown: sections, probe: sectionsProbe } = useShownSections();
  const { shown: commands, probe: commandsProbe } = useShownCommands();
  const shownKey = `${sections.map((s) => s.id).join(',')}|${commands.map((c) => c.id).join(',')}`;
  const items = useMemo<ShellCommand[]>(() => {
    const section = t('shell.search.section.inSubAccount', { name });
    const go = (path: string) => () => {
      if (session) touchRecent(session.userId, subAccountId);
      void navigate({ href: `/s/${subAccountId}/${path}` });
    };
    return [
      ...moduleIds.map((module) => ({ id: `sub-${module}`, section, label: t(moduleText(module).name), keywords: keywords(t(moduleText(module).keywords)), icon: moduleIcons[module], run: go(module) })),
      ...commands.map((c) => {
        const home = c.path.split(/[/?]/)[0] ?? '';
        return { id: `sub-area-${c.id}`, section, label: t(c.label), keywords: keywords(t(c.keywords)), icon: c.icon, ...(isModuleId(home) ? { hint: t(moduleText(home).name) } : {}), run: go(c.path) };
      }),
      ...sections.filter((s) => s.group !== 'agency').map((s) => ({ id: `sub-settings-${s.id}`, section, label: t(settingsSectionText(s.id).name), keywords: keywords(t(settingsSectionText(s.id).keywords)), icon: s.icon, hint: t('shell.search.section.settings'), run: go(s.home ?? `settings/${s.id}`) })),
    ];
  }, [t, name, subAccountId, session, navigate, shownKey]);
  useEffect(() => onItems({ subAccountId, items }), [onItems, subAccountId, items]);
  return (
    <>
      {sectionsProbe}
      {commandsProbe}
    </>
  );
}

function ClosedToStaff({ message }: { message: string }): ReactNode {
  const { t } = useApp();
  return (
    <div className="px-4 py-5 md:px-6" data-testid="agency-closed-staff">
      <Notice tone="danger" title={t('account.close.done')} description={message} />
    </div>
  );
}

function Suspended({ message }: { message: string }): ReactNode {
  const { t } = useApp();
  return (
    <div className="px-4 py-5 md:px-6" data-testid="agency-suspended">
      <Notice
        tone="danger"
        title={t('account.billing.standing.suspended')}
        description={message}
        action={
          <Button asChild size="sm" variant="primary">
            <AppLink href={BILLING_HREF}>{t('account.billing.open')}</AppLink>
          </Button>
        }
      />
    </div>
  );
}
