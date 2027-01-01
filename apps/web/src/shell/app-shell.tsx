// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, CommandMenu, EmptyState, TooltipProvider, shortcutLabel } from '@mados/ui';
import { Outlet, useMatches, useNavigate, useParams, useRouterState } from '@tanstack/react-router';
import { Boxes, Building2, CheckCheck, LogOut, Moon, Pause, Sparkles, Sun } from 'lucide-react';
import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState, type ReactNode, type Ref } from 'react';
import { ApiProvider, useApi, useOptionalApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import { isSingleBusiness } from '../api/session.ts';
import { WorkspaceDestination } from './workspace-destination.tsx';
import { pageTitle } from '../index.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { keywords } from '../i18n/translator.ts';
import { AnnouncementBanners } from '../account/announcement-banners.tsx';
import { ConfirmEmailBanner } from '../account/confirm-email-banner.tsx';
import { useOfferedApps } from '../account/offered-apps.tsx';
import { OfferBanner } from '../account/offer-banner.tsx';
import { areaCommands, areaShellParts } from '../areas/index.ts';
import { useShownCommands, useShownSections } from '../areas/shown-sections.tsx';
import { settingsSectionText } from '../pages/settings-page.tsx';
import { pageOfKind } from '../records/routes.ts';
import { readRecentRecords } from '../records/recent.ts';
import { isModuleId, moduleIcons, moduleIds, moduleText, PREVIEW_SUB_ACCOUNT, type LayoutEntries } from '../menu.ts';
import { pageKeyAt } from './menu-pages.ts';
import { touchRecentPage } from './recent-pages.ts';
import { AssistantOpener, AssistantPanel, type AboutChip, type OpenAssistantOptions } from './assistant-panel.tsx';
import { iconOfKind, useRecordSearch, type ShellCommand } from './commands.ts';
import { AccountScope, BootRead, touchRecent, useMenuCollapsed, useStaff } from './scope.tsx';
import { InBusinessZone } from '../shared/in-business-zone.tsx';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useCustomObjects } from './custom-objects.tsx';
import { deviceIsApple, SHORTCUTS, shortcutFor } from './shortcuts.ts';
import { ScriptSlotBar, ScriptsProvider } from '../extensions/host.tsx';
import { BrandCss } from './brand-css.tsx';
import { BrandLook } from './brand-look.tsx';
import { MenuSearch, ShellFrame, useFrameMenu, useWideMenu } from './frame.tsx';
import { LiveUpdates } from './live-updates.tsx';
import { AllowedPage, ParkedFromBoot, SwitchedOffPage, useSwitchedOff } from './parked.tsx';
import { PreferencesSync } from './preferences-sync.tsx';
import { shownTheme } from '../preferences.ts';
import { ModuleTabs } from './module-tabs.tsx';
import { ModuleCrumb, menuLinkPath, SubAccountMenu, type BrandMenu, type MenuPins } from './sidebar.tsx';
import { SubAccountSwitcher } from './switcher.tsx';
import { ShellSlotsProvider } from './slots.tsx';
import { ToastProvider, useToast } from './toasts.tsx';
import { UndoAheadProvider } from '../shared/undo-ahead.tsx';
import { TopBar } from './top-bar.tsx';
import { WalletBalance } from './wallet-balance.tsx';

export const kindText = (kind: string): MessageKey =>
  (['contact', 'company', 'opportunity', 'task', 'project', 'product', 'ticket', 'prospect'].includes(kind) ? `shell.kind.${kind}` : 'shell.kind.record') as MessageKey;

function BrandLayout({ children }: { children: (collapsed: boolean, menu: BrandMenu | undefined, layout: LayoutEntries | null | undefined, pins: MenuPins, edit: MenuEdit) => ReactNode }) {
  const api = useApi();
  const toast = useToast();
  const { t } = useApp();
  const boot = useBoot();
  const menu = boot.data?.menu?.ok ? boot.data.menu.data : undefined;
  const layout = useToolQuery('menu.layout.get', {});
  const pinned = useToolQuery('menu.pins.get', {});
  const saved = pinned.data?.pins;
  const current = useMemo(() => saved && [...new Set(saved.map((key) => (key === 'p.objects' ? 'custom-objects' : key)))], [saved]);
  const toggle = useCallback(
    (key: string) => {
      const was = current ?? [];
      const next = was.includes(key) ? was.filter((k) => k !== key) : [...was, key].slice(-20);
      api.cache.update<{ pins: string[] }>('menu.pins.get', () => ({ pins: next }));
      api.change('menu.pins.set', { pins: next }).then(
        () => api.cache.invalidate('menu.pins.get'),
        () => {
          api.cache.invalidate('menu.pins.get');
          toast({ message: t('shell.menu.pinFailed'), tone: 'danger' });
        },
      );
    },
    [api, current, toast, t],
  );
  const pins = useMemo<MenuPins>(() => ({ pins: current ?? [], toggle }), [current, toggle]);
  const [editLayouts, setEditLayouts] = useState<EditLayouts>(null);
  const edit = useMemo<MenuEdit>(() => ({ layouts: editLayouts, saved: () => api.cache.invalidate('menu.layout.get') }), [editLayouts, api]);
  return (
    <BrandLook>
      <AccountScope>
        <IfMay tool="menu.layouts.update">
          <LayoutsProbe onResult={setEditLayouts} />
        </IfMay>
      </AccountScope>
      {children(menu?.layout.collapsed ?? false, menu, layout.data ? (layout.data.layout?.entries ?? null) : undefined, pins, edit)}
    </BrandLook>
  );
}

type EditLayouts = ToolOutput<'menu.layouts.list'>['layouts'] | null;
interface MenuEdit {
  layouts: EditLayouts;
  saved: () => void;
}

function LayoutsProbe({ onResult }: { onResult: (layouts: EditLayouts) => void }) {
  const layouts = useToolQuery('menu.layouts.list', {}).data?.layouts ?? null;
  useEffect(() => onResult(layouts), [layouts, onResult]);
  return null;
}

const HELPS = ['billing.get', 'accounts.reopen'];

function StoppedPage({ title }: { title: string }) {
  const { t } = useApp();
  const { setSession } = useSession();
  const navigate = useNavigate();
  const may = useToolQuery('session.get', { tools: HELPS });
  const helps = may.data !== undefined && may.data.may.length > 0;
  useEffect(() => {
    if (helps) void navigate({ to: '/agency', replace: true });
  }, [helps, navigate]);
  if (may.loading || helps) return null;
  return (
    <main className="flex min-h-dvh items-center justify-center">
      <EmptyState
        size="page"
        icon={Pause}
        title={title}
        action={
          <Button
            variant="ghost"
            onClick={() => {
              void navigate({ to: '/sign-in' });
              setSession(null);
            }}
          >
            {t('shell.account.signOut')}
          </Button>
        }
        data-testid="stopped-page"
      />
    </main>
  );
}

function StandingGate({ children }: { children: ReactNode }) {
  const { t } = useApp();
  const api = useApi();
  const boot = useBoot();
  const navigate = useNavigate();
  const pathname = useRouterState({ select: state => state.location.pathname });
  const billingPath = `/s/${api.subAccountId}/settings/billing`;
  const standing = boot.error?.body.standing?.kind;
  const paused = standing === 'sub-account-paused';
  const recovery = useToolQuery('client-plans.subscription.get', paused ? {} : null);
  const subscription = recovery.data?.subscription;
  const recoverable = Boolean(subscription?.restartSubscriptionId && ['ended', 'awaiting-payment', 'past-due'].includes(subscription.status));
  useEffect(() => {
    if (recoverable && pathname !== billingPath) void navigate({ href: billingPath, replace: true });
  }, [recoverable, pathname, billingPath, navigate]);
  const { refresh, loading } = boot;
  useEffect(() => {
    if (loading) void refresh();
  }, [loading, refresh]);
  useEffect(() => {
    if (standing === undefined) return;
    const check = () => {
      if (!document.hidden) void refresh();
    };
    window.addEventListener('focus', check);
    document.addEventListener('visibilitychange', check);
    return () => {
      window.removeEventListener('focus', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [standing, refresh]);
  const restarted = paused && subscription !== undefined && subscription !== null && !recoverable;
  useEffect(() => {
    if (restarted) void refresh();
  }, [restarted, refresh]);
  if (standing !== undefined && !paused) {
    return (
      <BrandLook>
        <AccountScope>
          <StoppedPage title={standing === 'account-closed' ? t('account.close.done') : standing === 'account-suspended' ? t('account.billing.standing.suspended') : (boot.error?.message ?? '')} />
        </AccountScope>
      </BrandLook>
    );
  }
  if (!paused || (recoverable && pathname === billingPath)) return children;
  if (recovery.loading || recoverable) return null;
  return (
    <BrandLook>
      <PausedPage />
    </BrandLook>
  );
}

function PausedPage() {
  const { t, brand } = useApp();
  const { session, setSession } = useSession();
  const { subAccountId } = useParams({ from: '/s/$subAccountId' });
  const navigate = useNavigate();
  const others = session?.subAccounts.filter((sub) => sub.id !== subAccountId) ?? [];
  const name = session?.subAccounts.find((sub) => sub.id === subAccountId)?.name ?? '';
  return (
    <main className="flex min-h-dvh items-center justify-center">
      <EmptyState
        size="page"
        icon={Pause}
        title={t('shell.paused.title', { name })}
        description={t('shell.paused.ask', { brand: session?.brand?.name ?? brand.name })}
        action={
          <div className="flex flex-col items-center gap-2">
            {others.map((sub) => (
              <Button key={sub.id} variant="secondary" onClick={() => void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: sub.id, module: 'home' } })}>
                {t('shell.command.switchTo', { name: sub.name })}
              </Button>
            ))}
            <Button
              variant="ghost"
              onClick={() => {
                void navigate({ to: '/sign-in' });
                setSession(null);
              }}
            >
              {t('shell.account.signOut')}
            </Button>
          </div>
        }
        data-testid="paused-page"
      />
    </main>
  );
}

export function AppShell() {
  const { session } = useSession();
  const { subAccountId } = useParams({ from: '/s/$subAccountId' });
  const subAccount = session?.subAccounts.find((sub) => sub.id === subAccountId) ?? null;
  if (session && subAccountId !== PREVIEW_SUB_ACCOUNT && subAccount?.otherBrand !== false) {
    return (
      <ApiProvider session={session} subAccountId={null}>
        <WorkspaceDestination key={subAccountId} subAccountId={subAccountId} />
      </ApiProvider>
    );
  }
  return (
    <TooltipProvider delayDuration={400}>
      {subAccount && session ? (
        <ApiProvider session={session} subAccountId={subAccount.id}>
          <ToastProvider>
            <BootRead syncSession />
            <AccountScope>
              <BootRead />
            </AccountScope>
            <PreferencesSync key={subAccount.id} />
            <LiveUpdates />
            <BrandCss />
            <ShellSlotsProvider>
              <UndoAheadProvider>
                <StandingGate>
                  <ScriptsProvider>
                    <BrandLayout>{(collapsed, menu, layout, pins, edit) => <ParkedFromBoot><Frame brandCollapsed={collapsed} brandMenu={menu} layout={layout} pins={pins} edit={edit} /></ParkedFromBoot>}</BrandLayout>
                  </ScriptsProvider>
                  {areaShellParts.map((Part, i) => (
                    <Part key={i} />
                  ))}
                </StandingGate>
              </UndoAheadProvider>
            </ShellSlotsProvider>
          </ToastProvider>
        </ApiProvider>
      ) : (
        <ShellSlotsProvider>
          <Frame brandCollapsed={false} />
        </ShellSlotsProvider>
      )}
    </TooltipProvider>
  );
}

const BUSINESS_CLOCK: ReadonlySet<string> = new Set(['marketing', 'memberships', 'opportunities', 'payments', 'reporting', 'reputation', 'sites', 'tasks']);
const ASSISTANT = ['assistant.messages.send'] as const;

function Frame({ brandCollapsed, brandMenu, layout, pins, edit }: { brandCollapsed: boolean; brandMenu?: BrandMenu | undefined; layout?: LayoutEntries | null | undefined; pins?: MenuPins; edit?: MenuEdit }) {
  const { t, brand } = useApp();
  const { subAccountId } = useParams({ from: '/s/$subAccountId' });
  const path = useRouterState({ select: (state) => state.location.pathname.split('/').slice(3).join('/') });
  const search = useRouterState({ select: (state) => state.location.searchStr });
  const module = path.split('/')[0] ?? '';
  const current = isModuleId(module) ? module : null;
  const { session, setSession } = useSession();
  const api = useOptionalApi();
  const subAccount = session?.subAccounts.find((sub) => sub.id === subAccountId) ?? null;
  const navigate = useNavigate();
  const openThread = useMatches({ select: (matches) => matches.some((m) => m.routeId === '/s/$subAccountId/conversations/$conversationId') });
  const focused = useMatches({ select: (matches) => matches.some((m) => m.staticData.focus === true) });
  const apple = useMemo(deviceIsApple, []);
  const searchMenu = useRef<SearchControl>(null);
  const [assistantOpen, setAssistantOpen] = useState(false);
  const [firstRun, setFirstRun] = useState(false);
  const [prompt, setPrompt] = useState<{ text: string; at: number; about?: readonly AboutChip[]; chatId?: string } | null>(null);
  useEffect(() => {
    if (assistantOpen) return;
    setPrompt(null);
    setFirstRun(false);
  }, [assistantOpen]);
  const { may, probe: assistantProbe } = useMay(ASSISTANT);
  const assists = may === undefined || mayShow(may, ASSISTANT[0]);
  const openAssistant = useCallback((options?: OpenAssistantOptions) => {
    setFirstRun(options?.firstRun === true);
    setPrompt(options?.prompt || options?.about?.length || options?.chatId ? { text: options.prompt ?? '', at: Date.now(), ...(options.about ? { about: options.about } : {}), ...(options.chatId ? { chatId: options.chatId } : {}) } : null);
    setAssistantOpen(true);
  }, []);
  const askedChat = new URLSearchParams(search).get('assistant');
  useEffect(() => {
    if (!askedChat) return;
    if (assists) openAssistant({ chatId: askedChat });
    void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId, module: 'home' }, replace: true });
  }, [askedChat]);
  const [collapsed, setCollapsed] = useMenuCollapsed(session?.userId ?? null, brandCollapsed);
  const off = useSwitchedOff()(path + search);
  const page = off !== null ? <SwitchedOffPage feature={off} /> : api ? <AllowedPage path={path} search={search}>{BUSINESS_CLOCK.has(module) ? <InBusinessZone><Outlet /></InBusinessZone> : <Outlet />}</AllowedPage> : <Outlet />;
  const frame = useFrameMenu(collapsed, setCollapsed);
  const wide = useWideMenu();

  const offMenu = current ? undefined : areaCommands.find((c) => c.path === module);
  const framedLink = module === 'link' ? brandMenu?.items.find((item) => item.link && menuLinkPath(item.key) === path) : undefined;
  const { here: objectHere, probe: objectProbe } = useCustomObjects(path, search);
  const screen = current ? t(moduleText(current).name) : framedLink ? framedLink.label : offMenu ? (objectHere?.plural ?? t(offMenu.label)) : '';
  const moduleRow = screen !== '' && current !== 'settings';

  const framePages = useMemo(() => (current && moduleRow ? [screen, ...areaCommands.filter((c) => c.path.split(/[/?]/)[0] === current || c.tabOf === current).map((c) => t(c.label))] : []), [current, moduleRow, screen, t]);

  useEffect(() => {
    document.title = pageTitle(screen, brand.name);
  }, [screen, brand.name]);

  useEffect(() => {
    if (session && subAccount) touchRecent(session.userId, subAccount.id);
  }, [session?.userId, subAccount?.id]);

  useEffect(() => {
    const page = pageKeyAt(path, search);
    if (session && subAccount && page && page !== 'settings') touchRecentPage(session.userId, subAccount.id, page);
  }, [session?.userId, subAccount?.id, path, search]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const action = shortcutFor(event, apple);
      if (!action) return;
      event.preventDefault();
      if (action === 'search') searchMenu.current?.toggle();
      else if (assists) setAssistantOpen((open) => !open);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [apple, assists]);

  const signOut = () => {
    void navigate({ to: '/sign-in' });
    setSession(null);
  };
  const switchTo = (id: string) => void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: id, module: current ?? 'home' } });

  return (
    <AssistantOpener.Provider value={assists ? openAssistant : null}>
      {api ? assistantProbe : null}
      {focused ? page : (
      <ShellFrame
        state={frame}
        menuLabel={t('nav.label')}
        menuTop={
          <>
            <SubAccountSwitcher currentId={subAccount?.id ?? null} label={subAccount ? subAccount.name : t('shell.subAccount.preview')} onSwitch={switchTo} />
            <MenuSearch onSearch={() => searchMenu.current?.open()} shortcut={shortcutLabel(SHORTCUTS.search, apple)} apple={apple} />
          </>
        }
        menu={
          <SubAccountMenu
            subAccountId={subAccountId}
            current={current}
            path={path}
            search={search}
            {...(subAccount && assists ? { onAssistant: () => setAssistantOpen((open) => !open) } : {})}
            settingsInMenu={wide && !frame.collapsed}
            brandMenu={brandMenu}
            layout={layout}
            {...(pins ? { pins } : {})}
            userId={session?.userId ?? null}
            editLayouts={edit?.layouts ?? null}
            placeName={subAccount?.name ?? ''}
            {...(edit ? { onLayoutSaved: edit.saved } : {})}
          />
        }
        frameTitle={screen === '' ? null : screen}
        framePages={framePages}
        topBar={
          <TopBar
            {...(subAccount && session
              ? {
                  account: {
                    userName: session.userName,
                    onSignOut: signOut,
                    onSettings: () => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: 'preferences' } }),
                  },
                }
              : {})}
            live={api !== null}
            apple={apple}
            assistantOpen={assistantOpen}
            onSearch={() => searchMenu.current?.open()}
            {...(assists ? { onAssistant: () => setAssistantOpen((open) => !open) } : {})}
            onToggleMenu={frame.toggle}
            {...(api && subAccount ? { extra: <WalletBalance subAccountId={subAccount.id} /> } : {})}
            hideModuleRowOnPhone={openThread}
            title={moduleRow ? undefined : screen}
            below={moduleRow ? <ModuleTabs subAccountId={subAccountId} module={current} title={screen} {...(api && current ? { lead: <ModuleCrumb subAccountId={subAccountId} module={current} brandMenu={brandMenu} layout={layout} title={screen} /> } : {})} /> : null}
          />
        }
        panel={assistantOpen && assists ? <AssistantPanel key={firstRun ? 'setup' : 'chat'} screen={screen} firstRun={firstRun} {...(prompt ? { prompt } : {})} onClose={() => { setAssistantOpen(false); setFirstRun(false); setPrompt(null); }} /> : null}
      >
        {api && module === 'objects' ? objectProbe : null}
        {api ? <ScriptSlotBar /> : null}
        {api ? <ConfirmEmailBanner /> : null}
        {api ? <OfferBanner /> : null}
        {api ? <AnnouncementBanners subAccountId={subAccountId} /> : null}
        {page}
      </ShellFrame>
      )}
      <WorkspaceCommands ref={searchMenu} switchTo={switchTo} signOut={signOut} {...(assists ? { openAssistant, showAssistant: () => setAssistantOpen(true) } : {})} />
    </AssistantOpener.Provider>
  );
}

interface SearchControl {
  open(): void;
  toggle(): void;
}

function WorkspaceCommands({ ref, switchTo, signOut, openAssistant, showAssistant }: {
  ref: Ref<SearchControl>;
  switchTo: (id: string) => void;
  signOut: () => void;
  openAssistant?: (options: OpenAssistantOptions) => void;
  showAssistant?: () => void;
}) {
  const { t, prefs, setPrefs } = useApp();
  const { subAccountId } = useParams({ from: '/s/$subAccountId' });
  const { session } = useSession();
  const api = useOptionalApi();
  const navigate = useNavigate();
  const [searchOpen, setSearchOpen] = useState(false);
  useImperativeHandle(ref, () => ({
    open: () => setSearchOpen(true),
    toggle: () => setSearchOpen((open) => !open),
  }), []);
  const { staff, probe } = useStaff();
  const { shown: allowed, probe: mayProbe } = useShownSections();
  const { offers, probe: offerProbe } = useOfferedApps(api !== null && searchOpen);
  const { shown: shownCommands, probe: commandsProbe } = useShownCommands();
  const { objects, probe: objectsProbe } = useCustomObjects();
  const switchedOff = useSwitchedOff();

  const commands = useMemo<ShellCommand[]>(() => {
    if (!searchOpen) return [];
    const sections = allowed.filter((s) => offers(s.id));
    const go = (href: string) => () => void navigate({ href });
    const actions: ShellCommand[] = [
      ...(staff === true && !isSingleBusiness(session) ? [{ id: 'action-agency', label: session?.account?.name ?? t('shell.subAccount.agency'), keywords: keywords(t('shell.command.agency.keywords')), icon: Building2, run: go('/agency') }] : []),
      ...(session?.subAccounts ?? [])
        .filter((sub) => sub.id !== subAccountId)
        .map((sub) => ({ id: `switch-${sub.id}`, label: t('shell.command.switchTo', { name: sub.name }), keywords: [sub.name], icon: Building2, run: () => switchTo(sub.id) })),
      { id: 'action-theme', label: shownTheme(prefs.theme) === 'dark' ? t('shell.command.light') : t('shell.command.dark'), keywords: keywords(t('shell.command.theme.keywords')), icon: shownTheme(prefs.theme) === 'dark' ? Sun : Moon, run: () => setPrefs({ theme: shownTheme(prefs.theme) === 'dark' ? 'light' : 'dark' }) },
      { id: 'approvals', label: t('approvals.title'), keywords: keywords(t('approvals.keywords')), icon: CheckCheck, run: go(`/s/${subAccountId}/approvals`) },
      ...(showAssistant ? [{ id: 'action-assistant', label: t('shell.assistant.label'), keywords: keywords(t('shell.assistant.keywords')), icon: Sparkles, run: showAssistant }] : []),
      ...(session ? [{ id: 'action-sign-out', label: t('shell.account.signOut'), keywords: keywords(t('shell.account.signOut.keywords')), icon: LogOut, run: signOut }] : []),
    ];
    const pages = t('shell.search.section.pages');
    const settings = t('shell.search.section.settings');
    const actionsSection = t('shell.search.section.actions');
    return [
      ...moduleIds.filter((module) => switchedOff(module) === null).map((module) => ({
        section: pages,
        id: module,
        label: t(moduleText(module).name),
        keywords: keywords(t(moduleText(module).keywords)),
        icon: moduleIcons[module],
        run: () => void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId, module } }),
      })),
      ...shownCommands.map((c) => {
        const home = c.path.split(/[/?]/)[0] ?? '';
        return {
          section: pages,
          id: `area-${c.id}`,
          label: t(c.label),
          keywords: keywords(t(c.keywords)),
          icon: c.icon,
          ...(isModuleId(home) ? { hint: t(moduleText(home).name) } : {}),
          run: go(`/s/${subAccountId}/${c.path}`),
        };
      }),
      ...objects.map((o) => ({
        section: pages,
        id: `object-${o.id}`,
        label: o.plural,
        keywords: [o.singular, o.key],
        icon: Boxes,
        hint: t('crm.objects.title'),
        run: () => void navigate({ to: '/s/$subAccountId/objects', params: { subAccountId }, search: { object: o.key } }),
      })),
      ...sections.flatMap((s) =>
        s.home !== undefined && areaCommands.some((c) => c.path === s.home && t(c.label) === t(settingsSectionText(s.id).name))
          ? []
          : [
              {
                section: settings,
                id: `settings-${s.id}`,
                label: t(settingsSectionText(s.id).name),
                keywords: keywords(t(settingsSectionText(s.id).keywords)),
                icon: s.icon,
                run: s.home !== undefined ? go(`/s/${subAccountId}/${s.home}`) : () => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: s.id } }),
              },
            ],
      ),
      ...actions.map((a) => ({ ...a, section: actionsSection })),
    ];
  }, [searchOpen, t, staff, allowed, offers, shownCommands, objects, switchedOff, api, session, subAccountId, prefs.theme, setPrefs, navigate, switchTo, showAssistant, signOut]);

  return (
    <>
      {api && searchOpen ? probe : null}
      {api && searchOpen ? mayProbe : null}
      {offerProbe}
      {api && searchOpen ? commandsProbe : null}
      {api && searchOpen ? objectsProbe : null}
      <WorkspaceSearch searchOpen={searchOpen} setSearchOpen={setSearchOpen} commands={commands} {...(openAssistant ? { openAssistant } : {})} />
    </>
  );
}

function WorkspaceSearch({ searchOpen, setSearchOpen, commands, openAssistant }: {
  searchOpen: boolean;
  setSearchOpen: (open: boolean) => void;
  commands: ShellCommand[];
  openAssistant?: (options: OpenAssistantOptions) => void;
}) {
  const { t } = useApp();
  const { subAccountId } = useParams({ from: '/s/$subAccountId' });
  const { session } = useSession();
  const subAccount = session?.subAccounts.find((sub) => sub.id === subAccountId);
  const navigate = useNavigate();
  const [query, setQuery] = useState('');
  const records = useRecordSearch(searchOpen ? query : '');
  const found = useMemo<ShellCommand[]>(
    () =>
      records.hits.flatMap((hit) => {
        const route = pageOfKind(hit.kind);
        if (!route) return [];
        return [
          {
            section: t('shell.search.section.records'),
            id: `record-${hit.id}`,
            label: hit.name || t('shell.kind.unnamed'),
            ...(hit.snippet || hit.about ? { detail: hit.snippet || hit.about || '' } : {}),
            icon: iconOfKind(hit.kind),
            hint: t(kindText(hit.kind)),
            run: () => void navigate({ href: route.replace('$subAccountId', subAccountId).replace('$recordId', hit.id) }),
          },
        ];
      }),
    [records.hits, subAccountId, navigate, t],
  );

  const askAbout = useCallback(
    (q: string): ShellCommand[] => [{ id: 'ask-assistant', section: t('shell.search.section.ask'), label: t('shell.search.ask'), icon: Sparkles, run: () => openAssistant?.({ prompt: q }) }],
    [t, openAssistant],
  );

  const recent = useMemo<ShellCommand[]>(() => {
    if (!searchOpen || !session || !subAccountId) return [];
    return readRecentRecords(session.userId, subAccountId).flatMap((r) => {
      const route = pageOfKind(r.kind);
      if (!route) return [];
      return [{ section: t('shell.search.section.recent'), id: `recent-${r.id}`, label: r.name, icon: iconOfKind(r.kind), hint: t(kindText(r.kind)), run: () => void navigate({ href: route.replace('$subAccountId', subAccountId).replace('$recordId', r.id) }) }];
    });
  }, [searchOpen, session, subAccountId, navigate, t]);

  return (
    <CommandMenu
      open={searchOpen}
      onOpenChange={(open) => {
        setSearchOpen(open);
        if (!open) setQuery('');
      }}
      items={query.trim() ? commands : [...recent, ...commands]}
      found={found}
      searching={records.searching}
      onQueryChange={setQuery}
      onSelect={(item) => item.run()}
      {...(subAccount && openAssistant ? { extra: askAbout } : {})}
      text={{
        title: t('shell.search.title'),
        placeholder: t('shell.search.title'),
        empty: t('shell.search.empty'),
        searching: t('shell.search.searching'),
        all: t('shell.search.all'),
      }}
    />
  );
}
