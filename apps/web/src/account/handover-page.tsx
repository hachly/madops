// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { Navigate, useSearch } from '@tanstack/react-router';
import { type ReactNode, useEffect, useMemo, useState } from 'react';
import { ApiProvider, useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import { keepPage } from '../api/oidc.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { visitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';
import { BILLING_HREF, CHOOSE_PLAN_HREF } from './billing-settings.tsx';
import { ConfirmEmailBanner } from './confirm-email-banner.tsx';
import { HANDOVER_REFRESH, HandoverPreviewLists } from './handover-settings.tsx';
import { LinkPage, SignedIn } from './install-app.tsx';
import { AppLink, errorOf, SkeletonRows } from './parts.tsx';

type Offer = ToolOutput<'handovers.offered'>['offers'][number];

export function HandoverPage() {
  const { token, id } = useSearch({ from: '/handover' });
  const { session } = useSession();
  if (token !== undefined) return <LinkedOffer token={token} />;
  return session ? (
    <SignedIn>
      <Offered {...(id === undefined ? {} : { id })} />
    </SignedIn>
  ) : (
    <Navigate to="/sign-in" search={{ next: `${window.location.pathname}${window.location.search}` }} replace />
  );
}

function LinkedOffer({ token }: { token: string }) {
  const { t } = useApp();
  const { session } = useSession();
  const client = useMemo(() => visitorClient(null), []);
  const [offer, setOffer] = useState<ToolOutput<'handovers.open'> | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  useEffect(() => {
    let live = true;
    client.call('handovers.open', { token }).then(
      (found) => (live ? setOffer(found) : undefined),
      (caught: unknown) => (live ? setError(errorOf(caught)) : undefined),
    );
    return () => {
      live = false;
    };
  }, [client, token]);
  useEffect(() => {
    if (!session) keepPage(`${window.location.pathname}${window.location.search}`);
  }, [session]);
  const next = encodeURIComponent(`/handover?token=${token}`);
  if (offer && session) {
    return (
      <SignedIn>
        <Offered id={offer.id} from={offer.fromAccount} token={token} />
      </SignedIn>
    );
  }
  return (
    <OfferPage offer={offer} error={error}>
      {offer ? (
        <div className="flex flex-col gap-2">
          {offer.signInAt.map((host, at) => (
            <Button key={host} asChild variant={at === 0 ? 'primary' : 'secondary'}>
              <a href={`https://${host}/sign-in?next=${next}`} data-testid="handover-sign-in">
                {t('signUpFlow.signInAt', { address: host })}
              </a>
            </Button>
          ))}
          {offer.signUpAt !== null ? (
            <Button asChild variant={offer.signInAt.length > 0 ? 'secondary' : 'primary'}>
              <a href={`${offer.signUpAt}?next=${next}`} data-testid="handover-sign-up">
                {t('handoverLink.signUp')}
              </a>
            </Button>
          ) : offer.signInAt.length === 0 ? (
            <p className="text-body text-text" data-testid="handover-no-sign-up">
              {offer.inUse ? t('handoverLink.inUse', { from: offer.fromAccount }) : t('handoverLink.noSignUp', { name: offer.subAccount, from: offer.fromAccount })}
            </p>
          ) : null}
        </div>
      ) : null}
    </OfferPage>
  );
}

function Offered({ id, from, token }: { id?: string; from?: string; token?: string }) {
  const list = useToolQuery('handovers.offered', {});
  const [accepted, setAccepted] = useState<Offer | null>(null);
  if (accepted) return <Accepted offer={accepted} />;
  if (!list.data) return <OfferPage offer={null} error={list.error ?? null} />;
  const offer = list.data.offers.find((o) => id === undefined || o.id === id);
  if (!offer) return from !== undefined ? <NotTheirs from={from} /> : <Navigate to="/" replace />;
  return (
    <OfferPage offer={offer} error={null}>
      <Answer key={offer.id} offer={offer} signUpAt={list.data.signUpAt} {...(token === undefined ? {} : { token })} onAccepted={() => setAccepted(offer)} />
    </OfferPage>
  );
}

function OfferPage({ offer, error, children }: { offer: Pick<Offer, 'subAccount' | 'fromAccount' | 'preview'> | null; error: ToolCallError | null; children?: ReactNode }) {
  const { t } = useApp();
  const { session } = useSession();
  const standing = session ? error?.body.standing?.kind : undefined;
  const fix = standing === 'account-suspended' ? { href: BILLING_HREF, label: t('account.billing.open') } : standing === 'account-closed' ? { href: '/agency/clients', label: t('account.close.reopen') } : null;
  return (
    <LinkPage title={offer ? t('handoverLink.title', { from: offer.fromAccount, name: offer.subAccount }) : t('handovers.viewTitle')} testId="handover-page">
      {error !== null ? (
        <Notice
          tone="danger"
          title={error.message}
          data-testid="handover-gone"
          {...(fix === null
            ? {}
            : {
                action: (
                  <Button asChild size="sm" variant="primary">
                    <AppLink href={fix.href}>{fix.label}</AppLink>
                  </Button>
                ),
              })}
        />
      ) : null}
      {error === null && !offer ? <SkeletonRows rows={4} /> : null}
      {offer ? (
        <>
          <HandoverPreviewLists preview={offer.preview} />
          {children}
        </>
      ) : null}
    </LinkPage>
  );
}

function NotTheirs({ from }: { from: string }) {
  const { t } = useApp();
  const { setSession } = useSession();
  const confirming = useToolQuery('auth.email-confirmation.get', {});
  return (
    <LinkPage title={t('handovers.viewTitle')} testId="handover-page">
      {confirming.data?.unconfirmed === true ? (
        <ConfirmEmailBanner />
      ) : confirming.data || confirming.error ? (
        <>
          <p className="text-body text-text" data-testid="handover-other-address">
            {t('handoverLink.otherAddress', { from })}
          </p>
          <Button className="self-start" onClick={() => setSession(null)} data-testid="handover-switch">
            {t('handoverLink.switch')}
          </Button>
        </>
      ) : (
        <SkeletonRows rows={2} />
      )}
    </LinkPage>
  );
}

function Accepted({ offer }: { offer: Offer }) {
  const { t } = useApp();
  const account = useBoot().data?.session.account ?? null;
  return (
    <LinkPage title={t('handoverLink.yours', { name: offer.subAccount })} testId="handover-page">
      <div className="flex flex-col items-start gap-3" data-testid="handover-done">
        {account && account.name !== offer.subAccount ? <p className="text-body text-text">{t('handoverLink.done', { name: offer.subAccount, account: account.name })}</p> : null}
        <Button asChild variant="primary">
          <AppLink href="/agency/clients">{account?.kind === 'single-business' ? t('handoverLink.openOwn', { name: offer.subAccount }) : t('handoverLink.open')}</AppLink>
        </Button>
      </div>
    </LinkPage>
  );
}

function Answer({ offer, token, signUpAt, onAccepted }: { offer: Offer; token?: string; signUpAt: string | null; onAccepted: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { session } = useSession();
  const account = useBoot().data?.session.account ?? null;
  const plan = useToolQuery('billing.get', offer.noRoom === null ? null : {}).data?.plan ?? null;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const name = offer.subAccount;
  const run = async (change: () => Promise<unknown>, done: () => void) => {
    setBusy(true);
    setError(null);
    try {
      await change();
      done();
    } catch (caught) {
      setError(errorOf(caught));
    }
    api.cache.invalidate(...HANDOVER_REFRESH);
    setBusy(false);
  };
  if (account === null) return <SkeletonRows rows={1} />;
  const linked = offer.toEmail === null || token !== undefined;
  const own = account.kind === 'single-business' ? session?.subAccounts[0] : undefined;
  const answers = (
    <>
      {linked ? null : <SendAgain id={offer.id} busy={busy} run={run} />}
      <Decline id={offer.id} busy={busy} run={run} />
    </>
  );
  const take = (label: string, replaces?: string) => (
    <Button variant="primary" className="h-auto min-h-control max-w-full whitespace-normal py-1 text-start" disabled={busy} onClick={() => void run(() => api.change('handovers.accept', { id: offer.id, ...(token === undefined ? {} : { token }), ...(replaces === undefined ? {} : { replaces }) }), onAccepted)} data-testid="handover-take">
      {label}
    </Button>
  );
  const said = !linked
    ? t('handoverLink.openEmail', { email: offer.toEmail ?? '' })
    : !offer.here
      ? t('handoverLink.ownAccount', { name, email: offer.toEmail ?? '' })
      : offer.noRoom !== null
        ? [plan?.subAccountLimit ? t('handoverLink.room', { plan: plan.name, count: plan.subAccountLimit }) : offer.noRoom, offer.replaces ? t('handoverLink.toTrash', { name, own: offer.replaces.name }) : ''].join(' ')
        : [own ? t('handoverLink.beside', { own: own.name }) : '', account.name === name ? t('handoverLink.forGood') : t('handoverLink.final', { account: account.name })].join(' ');
  return (
    <div className="flex flex-col items-start gap-3">
      {error ? <Notice tone="danger" title={error.message} data-testid="handover-refused" /> : null}
      <p className="text-body text-text" data-testid="handover-said">
        {said}
      </p>
      <div className="flex flex-wrap items-center gap-2">
        {!linked ? null : !offer.here ? (
          signUpAt !== null ? (
            <Button asChild variant="primary">
              <a href={`${signUpAt}?next=${encodeURIComponent(`/handover?token=${token ?? ''}`)}`} data-testid="handover-choose-plan">
                {t('handoverLink.choosePlan')}
              </a>
            </Button>
          ) : null
        ) : offer.noRoom === null ? (
          take(t('handoverLink.accept', { name }))
        ) : (
          <>
            {offer.replaces ? take(t('handoverLink.replace', { name, own: offer.replaces.name }), offer.replaces.id) : null}
            <Button asChild variant={offer.replaces ? 'secondary' : 'primary'}>
              <AppLink href={CHOOSE_PLAN_HREF} data-testid="handover-upgrade">
                {t('handoverLink.seePlans')}
              </AppLink>
            </Button>
          </>
        )}
        {!offer.here && session?.subAccounts[0] ? (
          <ApiProvider session={session} subAccountId={session.subAccounts[0].id}>
            {answers}
          </ApiProvider>
        ) : (
          answers
        )}
      </div>
    </div>
  );
}

interface Answering {
  id: string;
  busy: boolean;
  run: (change: () => Promise<unknown>, done: () => void) => Promise<void>;
}

function SendAgain({ id, busy, run }: Answering) {
  const { t } = useApp();
  const api = useApi();
  const [sentTo, setSentTo] = useState<string | null>(null);
  if (sentTo !== null) return <span className="text-body text-text-secondary">{t('handoverLink.sentAgain', { email: sentTo })}</span>;
  return (
    <Button variant="primary" disabled={busy} onClick={() => void run(async () => setSentTo((await api.change('handovers.link.send', { id })).data.toEmail), () => undefined)} data-testid="handover-send-again">
      {t('handoverLink.sendAgain')}
    </Button>
  );
}

function Decline({ id, busy, run }: Answering) {
  const { t } = useApp();
  const api = useApi();
  return (
    <Button disabled={busy} onClick={() => void run(() => api.change('handovers.cancel', { id }), () => window.location.assign('/'))} data-testid="handover-decline">
      {t('handovers.decline')}
    </Button>
  );
}
