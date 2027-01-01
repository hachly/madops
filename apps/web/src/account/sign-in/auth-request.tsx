// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice, Separator, Skeleton } from '@mados/ui';
import { Link, useSearch } from '@tanstack/react-router';
import { useEffect, useMemo, useState, type FormEvent, type ReactNode } from 'react';
import { readSignInInfo, takeHandover } from '../../api/oidc.ts';
import { justDisconnected } from '../../api/session.ts';
import { visitorClient } from '../../api/visitor.ts';
import { passkeysAvailable, signWithPasskey } from '../../api/webauthn.ts';
import { useApp } from '../../app-context.tsx';
import { ProviderMark } from '../sign-up/parts.tsx';
import { ConsentStep, type ConsentSubAccount } from './consent.tsx';
import { ProblemNotice, problemOf, SignInFrame, useSecondsLeft, type Problem } from './frame.tsx';

export interface RequestFor {
  kind: 'first-party' | 'mcp';
  clientId: string;
  clientName: string | null;
  clientDomain: string | null;
  redirectHost: string | null;
  verified: boolean;
}

interface Outside {
  social: ('google' | 'microsoft' | 'apple')[];
  companies: { id: string; issuerHost: string }[];
}

type Step =
  | { kind: 'loading' }
  | { kind: 'gone' }
  | { kind: 'password' }
  | { kind: 'code' }
  | { kind: 'set-up'; secret: string | null; recoveryCodes: string[] }
  | { kind: 'identity-provider' }
  | { kind: 'consent'; ticket: string; subAccounts: ConsentSubAccount[]; wholeAccount: boolean; single: boolean; staff: boolean }
  | { kind: 'leaving' };

export type ExternalReturn = { provider: string; code: string } | { failed: true };

export function AuthRequestSignIn({ authRequest, external }: { authRequest: string; external?: ExternalReturn }) {
  const { t } = useApp();
  const client = useMemo(() => visitorClient(null), []);
  const [request, setRequest] = useState<RequestFor | null>(null);
  const [outside, setOutside] = useState<Outside>({ social: [], companies: [] });
  const [passkeyOnly, setPasskeyOnly] = useState(false);
  const [offerSignup, setOfferSignup] = useState(false);
  const [signBack, setSignBack] = useState<{ host: string; providers: ('google' | 'apple')[] } | null>(null);
  const [step, setStep] = useState<Step>({ kind: 'loading' });
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [firstFactor, setFirstFactor] = useState<string | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  const [disconnected] = useState(justDisconnected);
  const seconds = useSecondsLeft(problem?.until ?? null);
  const paused = seconds > 0;
  const proven = firstFactor === null ? { email: email.trim(), password } : { firstFactor };

  const signIn = async (proofs: Record<string, unknown>) => {
    setBusy(true);
    setProblem(null);
    try {
      const made = await client.call('auth.sessions.create', { ...proofs, authRequest });
      if (made.callbackUrl !== undefined) {
        setStep({ kind: 'leaving' });
        window.location.assign(made.callbackUrl);
        return;
      }
      if (made.firstFactor !== undefined) setFirstFactor(made.firstFactor);
      if (made.needs === 'second-factor') setStep({ kind: 'code' });
      else if (made.needs === 'set-up-second-factor') setStep({ kind: 'set-up', secret: made.secret ?? null, recoveryCodes: made.recoveryCodes ?? [] });
      else if (made.needs === 'identity-provider') setStep({ kind: 'identity-provider' });
      else if (made.needs === 'consent' && made.connectTicket !== undefined) {
        setStep({ kind: 'consent', ticket: made.connectTicket, subAccounts: made.subAccounts ?? [], wholeAccount: made.accountScope === true, single: made.accountKind === 'single-business', staff: made.accountKind === 'install' });
      }
      else setStep({ kind: 'gone' });
    } catch (error) {
      setProblem(problemOf(error, t('signIn.failedDescription')));
      if (proofs['external'] !== undefined || proofs['handover'] !== undefined) setStep({ kind: 'password' });
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    let live = true;
    void Promise.all([
      client.call('auth.requests.get', { authRequest }),
      readSignInInfo(),
    ])
      .then(([found, info]) => {
        if (!live) return;
        setRequest(found);
        if (info?.outside) setOutside(info.outside);
        setPasskeyOnly(info?.passkeyOnly === true);
        setSignBack(found.kind === 'first-party' && info !== null && found.clientId === info.clients.web ? (info.signBack ?? null) : null);
        setOfferSignup(info?.publicSignup === true && found.kind === 'first-party' && found.clientId === info.clients.web);
        const handover = external === undefined ? takeHandover() : null;
        if (handover !== null) void signIn({ handover });
        else if (external === undefined) setStep({ kind: 'password' });
        else if ('failed' in external) {
          setProblem({ message: t('signIn.outsideFailed'), fields: {}, until: null });
          setStep({ kind: 'password' });
        } else void signIn({ external });
      })
      .catch(() => {
        if (live) setStep({ kind: 'gone' });
      });
    return () => {
      live = false;
    };
  }, [client, authRequest]);

  const startOutside = async (provider: string) => {
    setBusy(true);
    setProblem(null);
    try {
      const started = await client.call('auth.external.start', { provider, authRequest });
      setStep({ kind: 'leaving' });
      window.location.assign(started.url);
    } catch (error) {
      setProblem(problemOf(error, t('signIn.failedDescription')));
      setBusy(false);
    }
  };

  const usePasskey = async () => {
    if (email.trim() === '') {
      setProblem({ message: t('signIn.passkeyEmailFirst'), fields: { email: t('signIn.passkeyEmailFirst') }, until: null });
      return;
    }
    setBusy(true);
    setProblem(null);
    let challenge: { session: string; options: unknown };
    try {
      challenge = await client.call('auth.passkey.challenge', { email: email.trim() });
    } catch (error) {
      setProblem(problemOf(error, t('signIn.failedDescription')));
      setBusy(false);
      return;
    }
    const credential = await signWithPasskey(challenge.options);
    if (credential === null) {
      setProblem({ message: t('signIn.passkeyCancelled'), fields: {}, until: null });
      setBusy(false);
      return;
    }
    await signIn({ email: email.trim(), passkey: { session: challenge.session, credential } });
  };

  const submitPassword = (event: FormEvent) => {
    event.preventDefault();
    void signIn({ email: email.trim(), password });
  };
  const submitCode = (event: FormEvent) => {
    event.preventDefault();
    void signIn({ ...proven, code: code.trim() });
  };
  const backToPassword = () => {
    setCode('');
    setFirstFactor(null);
    setProblem(null);
    setStep({ kind: 'password' });
  };

  if (step.kind === 'loading') {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-in">
        <div className="flex flex-col gap-3" aria-busy="true">
          <Skeleton className="w-1/2" />
          <Skeleton className="w-2/3" />
        </div>
      </SignInFrame>
    );
  }

  if (step.kind === 'gone') {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-in">
        <Notice tone="warning" title={t('signIn.gone')} data-testid="sign-in-gone" />
        <Link to="/sign-in" className="self-start text-body-medium text-text-accent hover:underline">
          {t('signIn.startAgain')}
        </Link>
      </SignInFrame>
    );
  }

  if (step.kind === 'leaving') {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-in">
        <p className="text-body text-text-secondary" role="status">
          {t('signIn.leaving')}
        </p>
      </SignInFrame>
    );
  }

  if (step.kind === 'consent' && request !== null) {
    return <ConsentStep request={request} ticket={step.ticket} subAccounts={step.subAccounts} wholeAccount={step.wholeAccount} single={step.single} staff={step.staff} onBack={backToPassword} />;
  }

  const forWhom = request?.kind === 'mcp' ? <Notice title={t('signIn.forAssistant', { host: request.redirectHost ?? request.clientId })} /> : null;
  const companies = outside.companies.map((c) => (
    <Button key={c.id} size="lg" className="w-full text-heading" type="button" disabled={busy || paused} onClick={() => void startOutside(c.id)} data-testid={`sign-in-company-${c.id}`}>
      {c.issuerHost ? t('signIn.withCompanyAt', { host: c.issuerHost }) : t('signIn.withCompany')}
    </Button>
  ));

  if (step.kind === 'code' || step.kind === 'set-up') {
    const codeError = problem?.fields['code'];
    const settingUp = step.kind === 'set-up';
    return (
      <SignInFrame title={settingUp ? t('signIn.setUpTitle') : t('signIn.codeTitle')} testId="sign-in">
        {forWhom}
        {settingUp && step.secret === null ? (
          <>
            <ProblemNotice problem={problem} seconds={seconds} />
            <Button size="lg" className="w-full text-heading" type="button" variant="primary" disabled={busy || paused} onClick={() => void signIn({ ...proven, setUp: 'authenticator' })} data-testid="sign-in-set-up">
              {busy ? t('signIn.checking') : t('signIn.setUpStart')}
            </Button>
            <Button size="lg" className="w-full text-heading" type="button" variant="ghost" onClick={backToPassword}>
              {t('signIn.back')}
            </Button>
          </>
        ) : (
          <form className="flex flex-col gap-3" onSubmit={submitCode} noValidate>
            {settingUp && step.secret !== null ? <NewAuthenticator secret={step.secret} recoveryCodes={step.recoveryCodes} email={email.trim()} /> : null}
            <p className="text-body text-text-secondary" id="sign-in-code-help">
              {settingUp ? t('signIn.setUpCodeHelp') : t('signIn.codeHelp')}
            </p>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="sign-in-code">{t('signIn.code')}</Label>
              <Input
                id="sign-in-code"
                className="h-control-lg rounded-md text-message"
                name="code"
                autoComplete="one-time-code"
                autoFocus
                required
                value={code}
                onChange={(e) => setCode(e.target.value)}
                aria-describedby={codeError ? 'sign-in-code-help sign-in-code-error' : 'sign-in-code-help'}
                aria-invalid={codeError ? true : undefined}
              />
              {codeError ? (
                <p id="sign-in-code-error" className="text-small text-danger">
                  {codeError}
                </p>
              ) : null}
            </div>
            <ProblemNotice problem={problem} seconds={seconds} />
            <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || paused || code.trim() === ''} data-testid="sign-in-code-submit">
              {busy ? t('signIn.checking') : t('signIn.verify')}
            </Button>
            <Button size="lg" className="w-full text-heading" type="button" variant="ghost" onClick={backToPassword}>
              {t('signIn.back')}
            </Button>
          </form>
        )}
      </SignInFrame>
    );
  }

  if (step.kind === 'identity-provider') {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-in">
        {forWhom}
        <Notice tone="warning" title={t('signIn.companyTitle')} data-testid="sign-in-identity-provider" />
        <ProblemNotice problem={problem} seconds={seconds} />
        {companies}
        <Button size="lg" className="w-full text-heading" type="button" variant="ghost" onClick={backToPassword}>
          {t('signIn.back')}
        </Button>
      </SignInFrame>
    );
  }

  const whyHere = disconnected === null ? null : <Notice title={t('signIn.companyDisconnected', { host: disconnected.host, domains: disconnected.domains.join(', ') })} data-testid="sign-in-company-disconnected" />;
  const providerNames = { google: t('signIn.google'), microsoft: t('signIn.microsoft'), apple: t('signIn.apple') };
  const signBackButtons = (signBack?.providers ?? [])
    .filter((p) => !outside.social.includes(p))
    .map((p) => {
      const here = window.location.host === signBack?.host;
      const href = `https://${signBack?.host ?? ''}/sign-in/social?provider=${p}${here ? '' : `&from=${encodeURIComponent(window.location.host)}`}`;
      return (
        <Button key={`back-${p}`} size="lg" className="w-full gap-2.5 text-heading" type="button" disabled={busy || paused} onClick={() => window.location.assign(href)} data-testid={`sign-in-back-${p}`}>
          <ProviderMark provider={p} />
          {t('signIn.withProvider', { provider: providerNames[p] })}
        </Button>
      );
    });
  const emailError = problem?.fields['email'];
  if (passkeyOnly) {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-in">
        {whyHere}
        {offerSignup ? (
          <div className="flex flex-col items-start gap-2 border-b border-border pb-4">
            <Link reloadDocument to="/sign-up" className="self-start text-body-medium text-text-accent hover:underline">
              {t('signUp.title')}
            </Link>
            <p className="text-body text-text-secondary">{t('signIn.workspaceAddressHelp')}</p>
          </div>
        ) : null}
        {signBackButtons.length > 0 ? (
          <div className="flex flex-col gap-2 border-b border-border pb-4">
            <p className="text-body text-text-secondary">{t('signIn.signBackHelp')}</p>
            {signBackButtons}
          </div>
        ) : null}
        {passkeysAvailable ? null : <Notice tone="warning" title={t('signIn.passkeyUnavailable')} description={t('signIn.passkeyUnavailableDescription')} />}
        <form
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            void usePasskey();
          }}
          noValidate
        >
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="sign-in-email">{t('signIn.email')}</Label>
            <Input
              id="sign-in-email"
              className="h-control-lg rounded-md text-message"
              name="email"
              type="email"
              autoComplete="username webauthn"
              autoFocus={!offerSignup}
              required
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              aria-describedby={emailError ? 'sign-in-email-error' : undefined}
              aria-invalid={emailError ? true : undefined}
            />
            {emailError ? (
              <p id="sign-in-email-error" className="text-small text-danger">
                {emailError}
              </p>
            ) : null}
          </div>
          <ProblemNotice problem={problem} seconds={seconds} />
          <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || paused || !passkeysAvailable || email.trim() === ''} data-testid="sign-in-passkey">
            {busy ? t('signIn.checking') : t('signIn.withPasskey')}
          </Button>
        </form>
      </SignInFrame>
    );
  }
  const passwordError = problem?.fields['password'];
  const others: ReactNode[] = [
    ...(passkeysAvailable
      ? [
          <Button key="passkey" size="lg" className="w-full text-heading" type="button" disabled={busy || paused} onClick={() => void usePasskey()} data-testid="sign-in-passkey">
            {t('signIn.withPasskey')}
          </Button>,
        ]
      : []),
    ...outside.social.map((p) => (
      <Button key={p} size="lg" className="w-full gap-2.5 text-heading" type="button" disabled={busy || paused} onClick={() => void startOutside(p)} data-testid={`sign-in-social-${p}`}>
        <ProviderMark provider={p} />
        {t('signIn.withProvider', { provider: providerNames[p] })}
      </Button>
    )),
    ...signBackButtons,
    ...companies,
  ];
  return (
    <SignInFrame title={t('signIn.title')} testId="sign-in">
      {forWhom ?? whyHere}
      <form className="flex flex-col gap-3" onSubmit={submitPassword} noValidate>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="sign-in-email">{t('signIn.email')}</Label>
          <Input
            id="sign-in-email"
            className="h-control-lg rounded-md text-message"
            name="email"
            type="email"
            autoComplete="username webauthn"
            autoFocus
            required
            value={email}
            onChange={(e) => setEmail(e.target.value)}
            aria-describedby={emailError ? 'sign-in-email-error' : undefined}
            aria-invalid={emailError ? true : undefined}
          />
          {emailError ? (
            <p id="sign-in-email-error" className="text-small text-danger">
              {emailError}
            </p>
          ) : null}
        </div>
        <div className="flex flex-col gap-1.5">
          <div className="flex items-baseline justify-between gap-2">
            <Label htmlFor="sign-in-password">{t('signIn.password')}</Label>
            <Link to="/sign-in/reset" search={email.trim() ? { email: email.trim() } : {}} className="inline-flex min-h-6 items-center text-small text-text-accent hover:underline pointer-coarse:min-h-control-sm" data-testid="sign-in-forgot">
              {t('signIn.forgot')}
            </Link>
          </div>
          <Input
            id="sign-in-password"
            className="h-control-lg rounded-md text-message"
            name="password"
            type="password"
            autoComplete="current-password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            aria-describedby={passwordError ? 'sign-in-password-error' : undefined}
            aria-invalid={passwordError ? true : undefined}
          />
          {passwordError ? (
            <p id="sign-in-password-error" className="text-small text-danger">
              {passwordError}
            </p>
          ) : null}
        </div>
        <ProblemNotice problem={problem} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || paused || email.trim() === '' || password === ''} data-testid="sign-in-submit">
          {busy ? t('signIn.checking') : t('signIn.submit')}
        </Button>
      </form>
      {others.length > 0 ? (
        <>
          <div className="flex items-center gap-3 py-1" aria-hidden="true">
            <Separator className="flex-1" />
            <span className="text-small text-text-muted">{t('signIn.or')}</span>
            <Separator className="flex-1" />
          </div>
          <div className="flex flex-col gap-2.5">{others}</div>
        </>
      ) : null}
    </SignInFrame>
  );
}

function NewAuthenticator({ secret, recoveryCodes, email }: { secret: string; recoveryCodes: string[]; email: string }) {
  const { t, brand } = useApp();
  const label = encodeURIComponent(email === '' ? brand.name : `${brand.name}:${email}`);
  const link = `otpauth://totp/${label}?secret=${encodeURIComponent(secret)}&issuer=${encodeURIComponent(brand.name)}`;
  return (
    <div className="flex flex-col gap-3" data-testid="sign-in-new-authenticator">
      <p className="text-body text-text-secondary">{t('signIn.setUpScan')}</p>
      <div className="flex flex-col gap-1.5">
        <span className="text-small-medium text-text-secondary">{t('signIn.setUpKey')}</span>
        <code className="break-all rounded-md border border-border bg-surface-subtle px-2 py-1 text-body text-text" data-testid="sign-in-secret">
          {secret.replace(/(.{4})/g, '$1 ').trim()}
        </code>
        <a href={link} className="text-small text-text-accent underline">
          {t('signIn.setUpOpenApp')}
        </a>
      </div>
      {recoveryCodes.length > 0 ? (
        <div className="flex flex-col gap-1.5">
          <span className="text-small-medium text-text-secondary">{t('signIn.recoveryCodes')}</span>
          <p className="text-small text-text-muted">{t('signIn.recoveryCodesHelp')}</p>
          <ul className="grid grid-cols-2 gap-1 rounded-md border border-border bg-surface-subtle p-2" data-testid="sign-in-recovery-codes">
            {recoveryCodes.map((c) => (
              <li key={c} className="text-body text-text">
                <code>{c}</code>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}

export function SignInExternalScreen() {
  const { authRequest, provider, id, token, failed } = useSearch({ from: '/sign-in/external' });
  const external = failed !== undefined || id === undefined || token === undefined ? { failed: true as const } : { provider, code: `${id}:${token}` };
  return <AuthRequestSignIn authRequest={authRequest} external={external} />;
}
