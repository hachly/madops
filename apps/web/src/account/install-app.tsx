// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BrandMark, Button, FieldRow, FieldRowsStacked, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { ShieldAlert } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { ApiProvider, useApi, useSession } from '../api/api-context.tsx';
import { readSignInInfo } from '../api/oidc.ts';
import { isSingleBusiness } from '../api/session.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { PreferencesSync } from '../shell/preferences-sync.tsx';
import { BootRead, useAccountStaff } from '../shell/scope.tsx';
import { ToastProvider } from '../shell/toasts.tsx';
import { AppLink, errorOf, SkeletonRows } from './parts.tsx';

type Installed = ToolOutput<'apps.install'>;

export interface AppApprovalProps {
  developerAppId: string;
  link?: string;
  submit?: string;
  onInstalled: (installed: Installed) => void;
  onCancel?: () => void;
}

export function AppApproval({ developerAppId, link, submit, onInstalled, onCancel }: AppApprovalProps) {
  const { t } = useApp();
  const api = useApi();
  const [asked, setAsked] = useState<Installed | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let current = true;
    api.call('apps.install', { developerAppId, preview: true, ...(link ? { link } : {}) }).then(
      (answer) => (current ? setAsked(answer) : undefined),
      (caught: unknown) => (current ? setError(errorOf(caught)) : undefined),
    );
    return () => {
      current = false;
    };
  }, [api, developerAppId, link]);
  const install = async () => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('apps.install', { developerAppId, ...(link ? { link } : {}) });
      api.cache.invalidate('apps.list', 'marketplace.apps.list');
      onInstalled(data);
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  const refused = error ? <Notice tone="danger" title={error.code === 'not_found' && link ? t('installApp.gone') : error.message} data-testid="install-refused" /> : null;
  if (!asked) return refused ?? <SkeletonRows />;
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid="install-screen">
      {refused}
      <p className="text-body-medium text-text">{t('market.screenTitle', { name: asked.name })}</p>
      <ul className="flex flex-col gap-1">
        {asked.screen.map((s) => (
          <li key={s.scope} className="flex items-start gap-2 text-body" data-sensitive={s.sensitive}>
            {s.sensitive ? <Icon icon={ShieldAlert} size="sm" className="mt-0.5 text-warning" /> : <span className="mt-2 size-1.5 shrink-0 rounded-full bg-text-muted" />}
            <span className={s.sensitive ? 'text-text' : 'text-text-secondary'}>
              {s.title}
              {s.sensitive ? <span className="block text-small text-warning">{t('market.sensitive')}</span> : null}
            </span>
          </li>
        ))}
      </ul>
      <div className="flex gap-2 pt-1">
        <Button variant="primary" disabled={busy} onClick={() => void install()} data-testid="install-confirm">
          {submit ?? t('market.installNow')}
        </Button>
        {onCancel ? (
          <Button variant="ghost" onClick={onCancel}>
            {t('records.cancel')}
          </Button>
        ) : null}
      </div>
    </div>
  );
}

const AGENCY = 'agency';

function InstallInPlace({ developerAppId, link }: { developerAppId: string; link: string }) {
  const { t } = useApp();
  const { session } = useApi();
  const staff = useAccountStaff() === true && !isSingleBusiness(session);
  const [picked, setPicked] = useState<string | null>(null);
  const [installed, setInstalled] = useState<string | null>(null);
  const places = [...session.subAccounts.filter((s) => s.otherBrand !== true).map((s) => ({ id: s.id, name: s.name })), ...(staff ? [{ id: AGENCY, name: t('installApp.agency') }] : [])];
  const place = places.find((p) => p.id === picked) ?? places[0];
  if (!place) return <Notice tone="info" title={t('installApp.nowhere')} />;
  if (installed !== null) {
    return (
      <div className="flex flex-col items-start gap-3" data-testid="install-done">
        <p className="text-body text-text">{t('installApp.done', { name: installed, place: place.name })}</p>
        <Button asChild variant="primary">
          <AppLink href={place.id === AGENCY ? '/agency/settings/apps' : `/s/${place.id}/settings/apps`}>{t('installApp.open')}</AppLink>
        </Button>
      </div>
    );
  }
  return (
    <>
      {places.length > 1 ? (
        <FieldRow label={t('installApp.place')} htmlFor="install-place">
          <Select value={place.id} onValueChange={setPicked}>
            <SelectTrigger id="install-place">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {places.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
      <ApiProvider session={session} subAccountId={place.id === AGENCY ? null : place.id}>
        <AppApproval key={place.id} developerAppId={developerAppId} link={link} submit={t('installApp.installIn', { place: place.name })} onInstalled={(made) => setInstalled(made.name)} />
      </ApiProvider>
    </>
  );
}

function hostOf(typed: string): string | null {
  try {
    const { host } = new URL(typed.includes('://') ? typed.trim() : `https://${typed.trim()}`);
    return host.includes('.') ? host : null;
  } catch {
    return null;
  }
}

function SignInFirst({ signUp = false }: { signUp?: boolean }) {
  const { t } = useApp();
  const [address, setAddress] = useState('');
  const page = `${window.location.pathname}${window.location.search}`;
  const host = hostOf(address);
  return (
    <div className="flex flex-col gap-6" data-testid="install-sign-in">
      <Button asChild variant="primary">
        <Link to="/sign-in" search={{ next: page }}>
          {t('installApp.signIn')}
        </Link>
      </Button>
      {signUp ? <SignUpInstead page={page} /> : null}
      <form
        className="flex flex-col gap-3 border-t border-border pt-4"
        onSubmit={(e) => {
          e.preventDefault();
          if (host !== null) window.location.assign(`https://${host}${page}`);
        }}
      >
        <FieldRowsStacked.Provider value={true}>
          <FieldRow label={t('installApp.elsewhere')} htmlFor="install-address">
            <Input id="install-address" inputMode="url" placeholder={t('installApp.addressPlaceholder')} value={address} onChange={(e) => setAddress(e.target.value)} />
          </FieldRow>
        </FieldRowsStacked.Provider>
        <Button type="submit" className="self-end" disabled={host === null}>
          {t('installApp.continue')}
        </Button>
      </form>
    </div>
  );
}

export function InstallAppPage() {
  const { developerAppId, linkToken } = useParams({ from: '/install/$developerAppId/$linkToken' });
  const { t } = useApp();
  return (
    <ArrivalPage title={t('installApp.title')} testId="install-app-page">
      <InstallInPlace developerAppId={developerAppId} link={linkToken} />
    </ArrivalPage>
  );
}

function SignUpInstead({ page }: { page: string }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  useEffect(() => void readSignInInfo().then((info) => setOpen(info?.publicSignup === true)), []);
  if (!open) return null;
  return (
    <Button asChild>
      <a href={`/sign-up?${new URLSearchParams({ next: page }).toString()}`} data-testid="arrival-sign-up">
        {t('signUp.title')}
      </a>
    </Button>
  );
}

export function SignedIn({ children }: { children: ReactNode }) {
  const { session } = useSession();
  return session ? (
    <ApiProvider session={session} subAccountId={null}>
      <ToastProvider>
        <BootRead syncSession />
        <PreferencesSync />
        {children}
      </ToastProvider>
    </ApiProvider>
  ) : null;
}

export function ArrivalPage({ title, testId, signUp = false, children }: { title: string; testId: string; signUp?: boolean; children: ReactNode }) {
  const { session } = useSession();
  return (
    <LinkPage title={title} testId={testId}>
      {session ? (
        <SignedIn>{children}</SignedIn>
      ) : (
        <SignInFirst signUp={signUp} />
      )}
    </LinkPage>
  );
}

export function LinkPage({ title, testId, children }: { title: string; testId: string; children: ReactNode }) {
  const { brand } = useApp();
  return (
    <div className="flex min-h-dvh flex-col items-center gap-6 bg-bg px-4 py-10" data-testid={testId} data-protected="">
      <div className="flex items-center gap-2">
        <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />
        <span className="text-product-name text-text">{brand.name}</span>
      </div>
      <main className="flex w-full max-w-120 flex-col gap-4">
        <h1 className="text-title-lg text-text">{title}</h1>
        {children}
      </main>
    </div>
  );
}
