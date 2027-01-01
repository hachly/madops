// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice, Skeleton } from '@mados/ui';
import { Link, useSearch } from '@tanstack/react-router';
import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { ApiProvider, useOptionalApi, useSession } from '../../api/api-context.tsx';
import { forgetPage, keepPage } from '../../api/oidc.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorClient } from '../../api/visitor.ts';
import { registerPasskey } from '../../api/webauthn.ts';
import { useApp } from '../../app-context.tsx';
import { ProblemNotice, problemOf, SignInFrame, useSecondsLeft, type Problem } from './frame.tsx';

interface InvitationPage {
  email: string;
  brandName: string;
  subAccountName: string | null;
  passkey?: boolean;
  signIn?: 'needed' | 'done' | undefined;
}

export function InvitationAccept({ token }: { token: string }) {
  const { t } = useApp();
  const { setSession } = useSession();
  const api = useOptionalApi();
  const client = useMemo(() => visitorClient(null), []);
  const [state, setState] = useState<{ kind: 'loading' } | { kind: 'gone'; message: string } | { kind: 'open'; page: InvitationPage } | { kind: 'done' }>({ kind: 'loading' });
  const [firstName, setFirstName] = useState('');
  const [lastName, setLastName] = useState('');
  const [password, setPassword] = useState('');
  const [again, setAgain] = useState('');
  const [mismatch, setMismatch] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  const seconds = useSecondsLeft(problem?.until ?? null);

  useEffect(() => {
    let live = true;
    if (api) forgetPage();
    if (token === '') {
      setState({ kind: 'gone', message: t('signIn.invite.goneDescription') });
      return;
    }
    client
      .call('auth.invitations.open', { token })
      .then((page) => (api && page.signIn ? api.call('auth.invitations.open', { token }).catch(() => page) : page))
      .then((page) => {
        if (live) setState({ kind: 'open', page });
      })
      .catch((error: unknown) => {
        if (live) setState({ kind: 'gone', message: error instanceof ToolCallError && error.code === 'invalid_input' ? error.message : t('signIn.invite.goneDescription') });
      });
    return () => {
      live = false;
    };
  }, [api, client, token, t]);

  const name = { firstName: firstName.trim(), lastName: lastName.trim() };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (password !== again) {
      setMismatch(true);
      return;
    }
    setMismatch(false);
    setBusy(true);
    setProblem(null);
    try {
      const accepted = await client.call('auth.invitations.accept', { token, ...name, password });
      if (accepted.next) {
        window.location.assign(accepted.next);
        return;
      }
      setState({ kind: 'done' });
    } catch (error) {
      if (error instanceof ToolCallError && error.code === 'not_found') setState({ kind: 'gone', message: t('signIn.invite.goneDescription') });
      else setProblem(problemOf(error, t('signIn.failedDescription')));
    } finally {
      setBusy(false);
    }
  };

  const acceptWithPasskey = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const started = await client.call('auth.invitations.passkey-options', { token });
      const credential = await registerPasskey(started.options);
      if (credential === null) {
        setProblem({ message: t('signIn.invite.passkeyCancelled'), fields: {}, until: null });
        return;
      }
      await client.call('auth.invitations.accept', { token, ...name, passkey: { passkeyId: started.passkeyId, credential } });
      setState({ kind: 'done' });
    } catch (error) {
      if (error instanceof ToolCallError && error.code === 'not_found') setState({ kind: 'gone', message: t('signIn.invite.goneDescription') });
      else setProblem(problemOf(error, t('signIn.failedDescription')));
    } finally {
      setBusy(false);
    }
  };

  const signIn = () => {
    const here = `/auth/invitations/open?token=${token}`;
    keepPage(here);
    setSession(null);
    window.location.assign(`/sign-in?next=${encodeURIComponent(here)}`);
  };

  const join = () => {
    setBusy(true);
    setProblem(null);
    api?.call('auth.invitations.join', { token }).then(
      ({ subAccountId }) => window.location.assign(`/s/${subAccountId}`),
      (error: unknown) => {
        if (error instanceof ToolCallError && error.code === 'not_found') setState({ kind: 'gone', message: t('signIn.invite.goneDescription') });
        else setProblem(problemOf(error, t('signIn.failedDescription')));
        setBusy(false);
      },
    );
  };

  if (state.kind === 'loading') {
    return (
      <SignInFrame title={t('signIn.invite.title')} testId="invitation">
        <div className="flex flex-col gap-3" aria-busy="true">
          <Skeleton className="w-1/2" />
          <Skeleton className="w-2/3" />
        </div>
      </SignInFrame>
    );
  }
  if (state.kind === 'gone') {
    return (
      <SignInFrame title={t('signIn.invite.title')} testId="invitation">
        <Notice tone="warning" title={t('signIn.invite.gone')} description={state.message} data-testid="invitation-gone" />
        <Link to="/sign-in" className="self-start text-body-medium text-text-accent hover:underline">
          {t('signIn.backToSignIn')}
        </Link>
      </SignInFrame>
    );
  }
  if (state.kind === 'done') {
    return (
      <SignInFrame title={t('signIn.invite.title')} testId="invitation">
        <Notice tone="success" title={t('signIn.invite.done')} data-testid="invitation-done" />
        <Link to="/sign-in" className="self-start text-body-medium text-text-accent hover:underline" data-testid="invitation-sign-in">
          {t('signIn.submit')}
        </Link>
      </SignInFrame>
    );
  }

  if (state.page.signIn) {
    const theirs = state.page.signIn === 'done';
    const { email } = state.page;
    return (
      <SignInFrame title={t('signIn.invite.join', { brand: state.page.subAccountName ?? state.page.brandName })} testId="invitation">
        <p className="text-body text-text-secondary">{api && !theirs ? t('signIn.invite.other', { email, name: api.session.userName }) : t('signIn.invite.help', { email })}</p>
        <ProblemNotice problem={problem} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="button" variant="primary" disabled={busy || seconds > 0} onClick={theirs ? join : signIn} data-testid={theirs ? 'invitation-join' : 'invitation-sign-in'}>
          {busy ? t('signIn.saving') : theirs ? t('signIn.invite.accept') : t('signIn.submit')}
        </Button>
      </SignInFrame>
    );
  }

  const nameFields = (
    <div className="flex flex-col gap-3 sm:flex-row">
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        <Label htmlFor="invite-first-name">{t('team.firstName')}</Label>
        <Input id="invite-first-name" className="h-control-lg rounded-md text-message" name="firstName" autoComplete="given-name" autoFocus required maxLength={200} value={firstName} onChange={(e) => setFirstName(e.target.value)} data-testid="invitation-first-name" />
      </div>
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        <Label htmlFor="invite-last-name">{t('team.lastName')}</Label>
        <Input id="invite-last-name" className="h-control-lg rounded-md text-message" name="lastName" autoComplete="family-name" maxLength={200} value={lastName} onChange={(e) => setLastName(e.target.value)} data-testid="invitation-last-name" />
      </div>
    </div>
  );

  if (state.page.passkey === true) {
    return (
      <SignInFrame title={t('signIn.invite.join', { brand: state.page.subAccountName ?? state.page.brandName })} testId="invitation">
        <p className="text-body text-text-secondary">{t('signIn.invite.passkeyHelp', { email: state.page.email })}</p>
        {nameFields}
        <ProblemNotice problem={problem} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="button" variant="primary" disabled={busy || seconds > 0 || name.firstName === ''} onClick={() => void acceptWithPasskey()} data-testid="invitation-passkey">
          {busy ? t('signIn.saving') : t('signIn.invite.passkeyAccept')}
        </Button>
      </SignInFrame>
    );
  }

  const passwordError = problem?.fields['password'];
  return (
    <SignInFrame title={t('signIn.invite.join', { brand: state.page.subAccountName ?? state.page.brandName })} testId="invitation">
      <p className="text-body text-text-secondary">{t('signIn.invite.help', { email: state.page.email })}</p>
      <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} noValidate>
        <input type="email" name="email" autoComplete="username" value={state.page.email} readOnly hidden />
        {nameFields}
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="invite-password">{t('signIn.invite.password')}</Label>
          <Input
            id="invite-password"
            className="h-control-lg rounded-md text-message"
            name="password"
            type="password"
            autoComplete="new-password"
            required
            minLength={8}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            aria-describedby={passwordError ? 'invite-password-error' : 'invite-password-help'}
            aria-invalid={passwordError ? true : undefined}
          />
          <p id="invite-password-help" className="text-small text-text-muted">
            {t('signIn.invite.passwordHelp')}
          </p>
          {passwordError ? (
            <p id="invite-password-error" className="text-small text-danger">
              {passwordError}
            </p>
          ) : null}
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="invite-again">{t('signIn.reset.again')}</Label>
          <Input
            id="invite-again"
            className="h-control-lg rounded-md text-message"
            name="again"
            type="password"
            autoComplete="new-password"
            required
            value={again}
            onChange={(e) => setAgain(e.target.value)}
            aria-describedby={mismatch ? 'invite-again-error' : undefined}
            aria-invalid={mismatch ? true : undefined}
          />
          {mismatch ? (
            <p id="invite-again-error" className="text-small text-danger">
              {t('signIn.reset.mismatch')}
            </p>
          ) : null}
        </div>
        <ProblemNotice problem={problem} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || seconds > 0 || name.firstName === '' || password === '' || again === ''} data-testid="invitation-accept">
          {busy ? t('signIn.saving') : t('signIn.invite.accept')}
        </Button>
      </form>
    </SignInFrame>
  );
}

export function InvitationOpenScreen() {
  const { token } = useSearch({ from: '/auth/invitations/open' });
  const { session } = useSession();
  const page = <InvitationAccept token={token} />;
  return session ? <ApiProvider session={session} subAccountId={null}>{page}</ApiProvider> : page;
}
