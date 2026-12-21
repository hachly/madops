// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice, Skeleton } from '@mados/ui';
import { Link, useSearch } from '@tanstack/react-router';
import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { ToolCallError } from '../../api/tools.ts';
import { visitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { ProblemNotice, problemOf, SignInFrame, useSecondsLeft, type Problem } from './frame.tsx';

function BackToSignIn() {
  const { t } = useApp();
  return (
    <Link to="/sign-in" className="self-start text-body-medium text-text-accent hover:underline" data-testid="back-to-sign-in">
      {t('signIn.backToSignIn')}
    </Link>
  );
}

export function PasswordResetRequest({ email: given }: { email?: string }) {
  const { t } = useApp();
  const client = useMemo(() => visitorClient(null), []);
  const [email, setEmail] = useState(given ?? '');
  const [sent, setSent] = useState<string | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  const seconds = useSecondsLeft(problem?.until ?? null);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setProblem(null);
    try {
      await client.call('auth.password-reset.request', { email: email.trim() });
      setSent(email.trim());
    } catch (error) {
      setProblem(problemOf(error, t('signIn.failedDescription')));
    } finally {
      setBusy(false);
    }
  };

  if (sent !== null) {
    return (
      <SignInFrame title={t('signIn.reset.title')} testId="password-reset-request">
        <Notice tone="success" title={t('signIn.reset.sent')} description={t('signIn.reset.sentDescription', { email: sent })} data-testid="password-reset-sent" />
        <BackToSignIn />
      </SignInFrame>
    );
  }

  const emailError = problem?.fields['email'];
  return (
    <SignInFrame title={t('signIn.reset.title')} testId="password-reset-request">
      <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} noValidate>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="reset-email">{t('signIn.email')}</Label>
          <Input
            id="reset-email"
            className="h-control-lg rounded-md text-message"
            name="email"
            type="email"
            autoComplete="username"
            autoFocus
            required
            value={email}
            onChange={(e) => setEmail(e.target.value)}
            aria-describedby={emailError ? 'reset-email-error' : undefined}
            aria-invalid={emailError ? true : undefined}
          />
          {emailError ? (
            <p id="reset-email-error" className="text-small text-danger">
              {emailError}
            </p>
          ) : null}
        </div>
        <ProblemNotice problem={problem} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || seconds > 0 || email.trim() === ''} data-testid="password-reset-submit">
          {busy ? t('signIn.sending') : t('signIn.reset.send')}
        </Button>
      </form>
      <BackToSignIn />
    </SignInFrame>
  );
}

export function PasswordResetOpen({ token }: { token: string }) {
  const { t } = useApp();
  const client = useMemo(() => visitorClient(null), []);
  const [state, setState] = useState<'loading' | 'gone' | 'open' | 'done'>('loading');
  const [password, setPassword] = useState('');
  const [again, setAgain] = useState('');
  const [mismatch, setMismatch] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  const seconds = useSecondsLeft(problem?.until ?? null);

  useEffect(() => {
    let live = true;
    if (token === '') {
      setState('gone');
      return;
    }
    client
      .call('auth.password-reset.open', { token })
      .then(() => {
        if (live) setState('open');
      })
      .catch(() => {
        if (live) setState('gone');
      });
    return () => {
      live = false;
    };
  }, [client, token]);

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
      await client.call('auth.password-reset.complete', { token, password });
      setState('done');
    } catch (error) {
      const found = problemOf(error, t('signIn.failedDescription'));
      if (error instanceof ToolCallError && error.code === 'not_found') setState('gone');
      else setProblem(found);
    } finally {
      setBusy(false);
    }
  };

  if (state === 'loading') {
    return (
      <SignInFrame title={t('signIn.reset.chooseTitle')} testId="password-reset-open">
        <div className="flex flex-col gap-3" aria-busy="true">
          <Skeleton className="w-1/2" />
          <Skeleton className="w-2/3" />
        </div>
      </SignInFrame>
    );
  }
  if (state === 'gone') {
    return (
      <SignInFrame title={t('signIn.reset.chooseTitle')} testId="password-reset-open">
        <Notice tone="warning" title={t('signIn.reset.gone')} data-testid="password-reset-gone" />
        <Link to="/sign-in/reset" className="self-start text-body-medium text-text-accent hover:underline">
          {t('signIn.reset.askAgain')}
        </Link>
      </SignInFrame>
    );
  }
  if (state === 'done') {
    return (
      <SignInFrame title={t('signIn.reset.chooseTitle')} testId="password-reset-open">
        <Notice tone="success" title={t('signIn.reset.done')} data-testid="password-reset-done" />
        <BackToSignIn />
      </SignInFrame>
    );
  }

  const passwordError = problem?.fields['password'];
  return (
    <SignInFrame title={t('signIn.reset.chooseTitle')} testId="password-reset-open">
      <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} noValidate>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="reset-password">{t('signIn.reset.newPassword')}</Label>
          <Input
            id="reset-password"
            className="h-control-lg rounded-md text-message"
            name="password"
            type="password"
            autoComplete="new-password"
            autoFocus
            required
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            aria-describedby={passwordError ? 'reset-password-error' : undefined}
            aria-invalid={passwordError ? true : undefined}
          />
          {passwordError ? (
            <p id="reset-password-error" className="text-small text-danger">
              {passwordError}
            </p>
          ) : null}
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="reset-again">{t('signIn.reset.again')}</Label>
          <Input
            id="reset-again"
            className="h-control-lg rounded-md text-message"
            name="again"
            type="password"
            autoComplete="new-password"
            required
            value={again}
            onChange={(e) => setAgain(e.target.value)}
            aria-describedby={mismatch ? 'reset-again-error' : undefined}
            aria-invalid={mismatch ? true : undefined}
          />
          {mismatch ? (
            <p id="reset-again-error" className="text-small text-danger">
              {t('signIn.reset.mismatch')}
            </p>
          ) : null}
        </div>
        <ProblemNotice problem={problem} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || seconds > 0 || password === '' || again === ''} data-testid="password-reset-save">
          {busy ? t('signIn.saving') : t('signIn.reset.save')}
        </Button>
      </form>
    </SignInFrame>
  );
}

export function PasswordResetScreen() {
  const { email } = useSearch({ from: '/sign-in/reset' });
  return <PasswordResetRequest {...(email === undefined ? {} : { email })} />;
}

export function PasswordResetOpenScreen() {
  const { token } = useSearch({ from: '/auth/password-reset/open' });
  return <PasswordResetOpen token={token} />;
}
