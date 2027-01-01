// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Link, useSearch } from '@tanstack/react-router';
import { Button, Notice, Skeleton } from '@mados/ui';
import { useEffect, useMemo, useRef, useState } from 'react';
import { keepConnect, pendingConnect, withKept } from '../../api/oidc.ts';
import { visitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { ProblemNotice, problemOf, SignInFrame, type Problem } from './frame.tsx';

type Provider = 'google' | 'apple';

type Step = { kind: 'working' } | { kind: 'choose'; email: string; choices: { choice: string; name: string; host: string }[] } | { kind: 'none'; email: string } | { kind: 'problem' };

export function SignBack(props: { provider: string; from: string | null; failed: boolean }) {
  const [{ provider, from, failed }] = useState(props);
  const { t } = useApp();
  const client = useMemo(() => visitorClient(null), []);
  const [step, setStep] = useState<Step>({ kind: 'working' });
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  const once = useRef(false);
  const [connecting] = useState(pendingConnect);
  const known: Provider | undefined = (['google', 'apple'] as const).find((p) => p === provider);

  useEffect(() => {
    if (once.current) return;
    once.current = true;
    const stop = (error: unknown) => {
      setProblem(problemOf(error, t('signIn.outsideFailed')));
      setStep({ kind: 'problem' });
    };
    const raw = new URLSearchParams(window.location.search);
    const id = raw.get('id');
    const token = raw.get('token');
    keepConnect(id === null || token === null);
    if (known === undefined || failed) {
      stop(null);
      return;
    }
    if (id === null || token === null) {
      void client.call('auth.sign-back.start', { provider: known, ...(from === null ? {} : { from }) }).then((started) => window.location.assign(started.url), stop);
      return;
    }
    window.history.replaceState(null, '', window.location.pathname);
    void client
      .call('auth.sign-back.providers', {})
      .then(() => client.call('auth.sign-back.read', { provider: known, code: `${id}:${token}`, ...(from === null ? {} : { from }) }))
      .then((found) => {
        if (found.next !== null) window.location.assign(withKept(found.next));
        else if (found.choices.length === 0) setStep({ kind: 'none', email: found.email });
        else setStep({ kind: 'choose', email: found.email, choices: found.choices });
      }, stop);
  }, [client]);

  const choose = async (choice: string) => {
    setBusy(true);
    setProblem(null);
    try {
      const chosen = await client.call('auth.sign-back.choose', { choice });
      window.location.assign(withKept(chosen.next));
    } catch (error) {
      setProblem(problemOf(error, t('signIn.outsideFailed')));
      setBusy(false);
    }
  };

  const again =
    known === undefined ? null : (
      <Button size="lg" className="w-full text-heading" type="button" variant="ghost" onClick={() => window.location.assign(`/sign-in/social?provider=${known}${from === null ? '' : `&from=${encodeURIComponent(from)}`}`)}>
        {t('signIn.withProvider', { provider: known === 'google' ? t('signIn.google') : t('signIn.apple') })}
      </Button>
    );

  const back = (
    <Link to="/sign-in" className="self-start text-body-medium text-text-accent hover:underline" data-testid="back-to-sign-in">
      {t('signIn.backToSignIn')}
    </Link>
  );

  if (step.kind === 'choose') {
    return (
      <SignInFrame title={t('signIn.signBackChooseTitle')} testId="sign-back">
        <ProblemNotice problem={problem} seconds={0} />
        <div className="flex flex-col gap-2.5">
          {step.choices.map((c) => (
            <Button key={c.choice} size="lg" className="w-full text-heading" type="button" disabled={busy} onClick={() => void choose(c.choice)} data-testid="sign-back-choice">
              {c.name} ({c.host})
            </Button>
          ))}
        </div>
      </SignInFrame>
    );
  }
  if (step.kind === 'none') {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-back">
        <Notice tone="warning" title={t('signIn.signBackNoneTitle')} description={t('signIn.signBackNone', { email: step.email })} data-testid="sign-back-none" />
        {connecting === null ? null : (
          <Button size="lg" className="w-full text-heading" type="button" onClick={() => window.location.assign(`/sign-up?plan=free&connect=${encodeURIComponent(connecting)}`)} data-testid="sign-back-create">
            {t('signIn.signBackCreate')}
          </Button>
        )}
        {again}
        {back}
      </SignInFrame>
    );
  }
  if (step.kind === 'problem') {
    return (
      <SignInFrame title={t('signIn.title')} testId="sign-back">
        <ProblemNotice problem={problem} seconds={0} />
        {again}
        {back}
      </SignInFrame>
    );
  }
  return (
    <SignInFrame title={t('signIn.title')} testId="sign-back">
      <div className="flex flex-col gap-3" aria-busy="true">
        <Skeleton className="w-1/2" />
        <Skeleton className="w-2/3" />
      </div>
    </SignInFrame>
  );
}

export function SignBackScreen() {
  const { provider, from, failed } = useSearch({ from: '/sign-in/social' });
  return <SignBack provider={provider} from={from ?? null} failed={failed !== undefined} />;
}
