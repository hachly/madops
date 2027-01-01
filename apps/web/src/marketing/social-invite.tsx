// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ExternalLink } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError, errorOf } from '../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { approvalOf } from '../shared/sign-in-window.ts';
import { BusyIcon, CONNECTING, useSignInWait } from '../shared/sign-in-wait.tsx';
import { googleFeatureOf, useGoogleDisclosure, YOUTUBE_TERMS_URL } from '../shared/google-disclosure.tsx';
import { StatusBadge } from './common.tsx';
import { Loading, PublicFrame } from './public-pages.tsx';

type Invite = ToolOutput<'social-accounts.invites.open'>;
type Network = Invite['networks'][number];

const SIGN_IN_WINDOW = 'mados-social-invite-sign-in';
const POPUP = 'popup,width=620,height=760';

type Stopped = 'expired' | 'gone';

function stoppedBy(error: unknown): Stopped | null {
  if (!(error instanceof ToolCallError)) return null;
  if (error.code === 'forbidden') return 'expired';
  if (error.code === 'not_found' || error.code === 'unauthenticated') return 'gone';
  return null;
}

type Pending = { kind: 'window'; network: Network; blocked: string | null } | { kind: 'code'; network: Network };

export function SocialInviteScreen() {
  const { t } = useApp();
  const { token = '' } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [invite, setInvite] = useState<Invite | null>(null);
  const [stopped, setStopped] = useState<Stopped | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const disclosure = useGoogleDisclosure();
  const [code, setCode] = useState('');
  const [asked, setAsked] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const wait = useSignInWait();
  const said = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (pending !== null || error !== null) said.current?.scrollIntoView({ block: 'nearest' });
  }, [pending, error]);

  useEffect(() => {
    let live = true;
    void visitorForLink((on) => on.call('social-accounts.invites.open', { invite: token })).then((found) => {
      if (!live) return;
      setClient(found.client);
      if (found.error) {
        const why = stoppedBy(found.error) ?? (found.error.code === 'invalid_input' ? 'gone' : null);
        if (why) setStopped(why);
        else setFailed(found.error.message);
      } else setInvite(found.data);
    });
    return () => {
      live = false;
    };
  }, [token]);

  const refused = (caught: unknown) => {
    const why = stoppedBy(caught);
    if (why) {
      setPending(null);
      setStopped(why);
      return;
    }
    setError(errorOf(caught).message);
  };

  const finish = async (network: Network, got: { code: string; state?: string }) => {
    if (!client) return false;
    const live = wait.connect();
    setError(null);
    try {
      await client.call('social-accounts.invites.connect', { invite: token, network: network.name, code: got.code, ...(got.state === undefined ? {} : { state: got.state }) });
      if (live()) setPending(null);
      if (live()) setCode('');
      setInvite(await client.call('social-accounts.invites.open', { invite: token }));
    } catch (caught) {
      refused(caught);
    } finally {
      if (live()) wait.rest();
    }
    return live();
  };

  const start = async (network: Network) => {
    setError(null);
    setAsked(network.name);
    wait.stop();
    if (approvalOf(network.signInUrl) === null) {
      window.open(network.signInUrl, '_blank', 'noopener');
      setCode('');
      setPending({ kind: 'code', network });
      return;
    }
    const on = client;
    if (on === null) return;
    setPending({ kind: 'window', network, blocked: null });
    const outcome = await wait.signIn({
      name: SIGN_IN_WINDOW,
      type: 'social-sign-in',
      ask: async () => {
        const { signInUrl } = await on.call('social-accounts.invites.connect', { invite: token, network: network.name });
        const approval = signInUrl === null ? null : approvalOf(signInUrl);
        if (approval === null) throw new Error(t('public.socialInvite.noLink', { network: network.label }));
        return approval;
      },
      accept: (data) => data['network'] === network.name,
      onBlocked: (url) => setPending({ kind: 'window', network, blocked: url }),
    });
    if (outcome === null) return;
    if (outcome.kind === 'code') {
      if (await finish(network, { code: outcome.code, state: outcome.state })) setPending(null);
      return;
    }
    setPending(null);
    if (outcome.kind === 'refused') setError(t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }));
    else if (outcome.kind === 'failed') refused(outcome.error);
  };

  const openBlocked = (network: Network, url: string) => {
    window.open(url, SIGN_IN_WINDOW, POPUP);
    setPending({ kind: 'window', network, blocked: null });
  };

  const inv = stopped === null ? invite : null;
  return (
    <PublicFrame testId="social-invite">
      {stopped === 'expired' ? <Notice tone="warning" title={t('public.socialInvite.expired')} description={t('public.socialInvite.expiredDescription')} data-testid="social-invite-expired" /> : null}
      {stopped === 'gone' ? <Notice tone="danger" title={t('public.socialInvite.gone')} description={t('public.socialInvite.goneDescription')} data-testid="social-invite-gone" /> : null}
      {failed !== null ? <Notice tone="danger" title={t('public.socialInvite.unavailable')} description={failed} /> : null}
      {invite === null && stopped === null && failed === null ? <Loading /> : null}
      {inv ? (
        <>
          <header className="flex flex-col gap-1">
            <h1 className="text-title-md text-text">{t('public.socialInvite.title')}</h1>
            {inv.requesterName ? (
              <p className="text-body text-text-muted" data-testid="social-invite-from">
                {t('public.socialInvite.askedBy', { name: inv.requesterName })}
              </p>
            ) : null}
          </header>

          <section className="flex flex-col gap-2" data-testid="social-invite-networks">
            {inv.networks.map((n) => (
              <Button key={n.name} variant="secondary" className="justify-between" disabled={wait.busy} aria-busy={(wait.busy && asked === n.name) || undefined} onClick={() => disclosure.ask(googleFeatureOf(n.name), () => void start(n))} data-testid={`social-invite-network-${n.name}`}>
                <span className="min-w-0 truncate">
                  {t('marketing.accounts.signIn', { network: n.label })} <span className="text-text-muted">· {t(`marketing.accounts.kind.${n.kind}` as MessageKey)}</span>
                </span>
                <BusyIcon busy={wait.busy && asked === n.name} icon={ExternalLink} />
              </Button>
            ))}
            {inv.networks.length === 0 ? <p className="text-body text-text-muted">{t('public.socialInvite.noNetworks')}</p> : null}
            {inv.networks.some((n) => n.name === 'youtube') ? (
              <p className="text-small text-text-muted" data-testid="social-invite-youtube-terms">
                {t('google.disclosure.youtubeTerms')}{' '}
                <a href={YOUTUBE_TERMS_URL} target="_blank" rel="noreferrer noopener" className="text-text-accent underline">
                  {t('google.disclosure.youtubeTermsLink')}
                </a>
              </p>
            ) : null}
            <div ref={said} className="flex flex-col gap-2 empty:hidden">
              {pending?.kind === 'window' && pending.blocked !== null && wait.phase !== 'connecting' ? (
                <Notice
                  tone="warning"
                  title={t('public.socialInvite.blocked')}
                  action={
                    <Button size="sm" onClick={() => openBlocked(pending.network, pending.blocked ?? '')} data-testid="social-invite-open-window">
                      {t('public.socialInvite.openWindow')}
                    </Button>
                  }
                />
              ) : null}
              {wait.phase === 'connecting' || (pending?.kind === 'window' && pending.blocked === null) ? <Notice title={t(wait.phase === 'connecting' ? CONNECTING : 'marketing.accounts.waitingSignIn')} data-testid="social-invite-waiting" /> : null}
              {pending?.kind === 'code' ? (
                <form
                  className="flex flex-col gap-2 rounded-md border border-border p-3"
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (code.trim()) void finish(pending.network, { code: code.trim() });
                  }}
                >
                  <p className="text-body text-text-muted">
                    {t('marketing.accounts.codeHelp')}{' '}
                    <a href={pending.network.signInUrl} target="_blank" rel="noreferrer" className="text-text-accent">
                      {t('marketing.accounts.openSignIn')}
                    </a>
                  </p>
                  <Label htmlFor="social-invite-code">{t('marketing.accounts.code')}</Label>
                  <div className="flex gap-2">
                    <Input id="social-invite-code" value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" data-testid="social-invite-code" />
                    <Button type="submit" variant="primary" disabled={wait.busy || !code.trim()} aria-busy={wait.busy || undefined} data-testid="social-invite-finish">
                      <BusyIcon busy={wait.busy} />
                      {t('marketing.accounts.finish')}
                    </Button>
                  </div>
                </form>
              ) : null}
              {error !== null ? <Notice tone="danger" title={error} data-testid="social-invite-error" /> : null}
            </div>
          </section>

          {inv.accounts.length ? (
            <section className="flex flex-col gap-2 border-t border-border pt-4" aria-labelledby="social-invite-accounts-title" data-testid="social-invite-accounts">
              <h2 id="social-invite-accounts-title" className="text-body-medium text-text">
                {t('public.socialInvite.accounts')}
              </h2>
              <ul className="flex flex-col">
                {inv.accounts.map((a) => (
                  <li key={a.id} className="flex items-center gap-2 border-b border-border py-2 last:border-b-0" data-testid={`social-invite-account-${a.name}`}>
                    <span className="min-w-0 flex-1 truncate text-body text-text">
                      {a.name} <span className="text-text-muted">· {a.networkLabel}</span>
                    </span>
                    {a.status === 'connected' ? null : <StatusBadge status={a.status} />}
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
        </>
      ) : null}
      {disclosure.dialog}
    </PublicFrame>
  );
}
