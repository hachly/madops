// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { ApiProvider, useApi } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import { useApp } from '../app-context.tsx';
import { NotFound } from '../pages/not-found.tsx';
import { BusyIcon } from '../shared/sign-in-wait.tsx';
import { useAccountStaff } from '../shell/scope.tsx';
import { ArrivalPage } from './install-app.tsx';
import { AppLink, errorOf } from './parts.tsx';
import { workApp, type WorkApp } from './work-apps.ts';

const connecting = (subAccountId: string, app: WorkApp) => `/s/${subAccountId}/settings/${app.id}?connect=1`;

function GoTo({ href }: { href: string }) {
  const navigate = useNavigate();
  useEffect(() => void navigate({ href, replace: true }), [href, navigate]);
  return null;
}

function ConnectHere({ app, code, place }: { app: WorkApp; code: string; place: { id: string; name: string } }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const connect = async () => {
    setBusy(true);
    setProblem(null);
    try {
      await api.change('sentry.connections.create', { code });
      await navigate({ href: `/s/${place.id}/settings/${app.id}`, replace: true });
    } catch (caught) {
      setProblem(errorOf(caught).message);
      setBusy(false);
    }
  };
  return (
    <>
      {problem ? <Notice tone="danger" title={t(`${app.id}.notConnected`)} description={problem} data-testid="connect-problem" /> : null}
      <Button variant="primary" className="self-start" disabled={busy} aria-busy={busy || undefined} onClick={() => void connect()} data-testid="connect-here">
        <BusyIcon busy={busy} />
        {t('sentry.connectIn', { place: place.name })}
      </Button>
    </>
  );
}

function PickSubAccount({ app, code }: { app: WorkApp; code: string | null }) {
  const { t } = useApp();
  const { session } = useApi();
  const staff = useAccountStaff() === true && !isSingleBusiness(session);
  const [picked, setPicked] = useState<string | null>(null);
  const places = session.subAccounts.filter((s) => s.otherBrand !== true);
  const place = places.find((p) => p.id === picked) ?? places[0];
  if (!place) {
    return (
      <Notice
        tone="info"
        title={t('signIn.consent.noSubAccounts')}
        action={
          staff ? (
            <Button asChild size="sm">
              <AppLink href="/agency/sub-accounts">{t('agency.nav.clients')}</AppLink>
            </Button>
          ) : undefined
        }
      />
    );
  }
  if (places.length === 1 && code === null) return <GoTo href={connecting(place.id, app)} />;
  return (
    <>
      {places.length > 1 ? (
        <FieldRow label={t('templates.page.subAccount')} htmlFor="connect-place">
          <Select value={place.id} onValueChange={setPicked}>
            <SelectTrigger id="connect-place" data-testid="connect-place">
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
      {code !== null ? (
        <ApiProvider key={place.id} session={session} subAccountId={place.id}>
          <ConnectHere app={app} code={code} place={place} />
        </ApiProvider>
      ) : (
        <Button asChild variant="primary" className="self-start">
          <AppLink href={connecting(place.id, app)} data-testid="connect-continue">
            {t('installApp.continue')}
          </AppLink>
        </Button>
      )}
    </>
  );
}

export function ConnectAppPage() {
  const app = workApp(useParams({ from: '/connect/$provider' }).provider);
  const { code }: { code?: unknown } = useSearch({ strict: false });
  const { t } = useApp();
  if (!app) return <NotFound />;
  return (
    <ArrivalPage title={t(`${app.id}.connect`)} testId="connect-app-page" signUp>
      <PickSubAccount app={app} code={app.chosen === null && typeof code === 'string' ? code : null} />
    </ArrivalPage>
  );
}
