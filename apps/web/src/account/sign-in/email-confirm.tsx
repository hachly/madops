// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button } from '@mados/ui';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { useEffect, useMemo, useState } from 'react';
import { ApiProvider, useApi, useSession } from '../../api/api-context.tsx';
import { visitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { asToolError } from '../../settings/access.tsx';
import { SignInFrame } from './frame.tsx';

type State = { kind: 'checking' } | { kind: 'done' } | { kind: 'gone'; why: string | null };

export function EmailConfirmOpen({ token }: { token: string }) {
  const { session } = useSession();
  if (!session) return <SignedOut token={token} />;
  return (
    <ApiProvider session={session} subAccountId={null}>
      <SignedIn token={token} />
    </ApiProvider>
  );
}

function SignedOut({ token }: { token: string }) {
  const client = useMemo(() => visitorClient(null), []);
  const navigate = useNavigate();
  const [state, setState] = useState<State>(token === '' ? { kind: 'gone', why: null } : { kind: 'checking' });
  useEffect(() => {
    if (token === '') return;
    let live = true;
    client.call('auth.email-confirmation.complete', { token }).then(
      (done) => {
        if (!live) return;
        if (done.next) window.location.assign(done.next);
        else setState({ kind: 'done' });
      },
      (error: unknown) => {
        if (!live) return;
        if (asToolError(error).code === 'unauthenticated') void navigate({ to: '/sign-in', search: { next: `/auth/email/confirm?token=${encodeURIComponent(token)}` }, replace: true });
        else setState({ kind: 'gone', why: null });
      },
    );
    return () => {
      live = false;
    };
  }, [client, navigate, token]);
  return <Shown state={state} />;
}

function SignedIn({ token }: { token: string }) {
  const api = useApi();
  const [state, setState] = useState<State>(token === '' ? { kind: 'gone', why: null } : { kind: 'checking' });
  useEffect(() => {
    if (token === '') return;
    let live = true;
    api.change('auth.email-confirmation.complete', { token }).then(
      () => live && setState({ kind: 'done' }),
      (error: unknown) => {
        const refused = asToolError(error);
        if (live) setState({ kind: 'gone', why: refused.code === 'forbidden' ? refused.message : null });
      },
    );
    return () => {
      live = false;
    };
  }, [api, token]);
  return <Shown state={state} />;
}

function Shown({ state }: { state: State }) {
  const { t } = useApp();
  if (state.kind === 'checking') return <SignInFrame title={t('emailConfirm.checking')} testId="email-confirm">{null}</SignInFrame>;
  if (state.kind === 'gone') {
    return (
      <SignInFrame title={t('emailConfirm.gone')} testId="email-confirm">
        <p className="text-body text-text-secondary" data-testid="email-confirm-gone">
          {state.why ?? t('emailConfirm.goneBody')}
        </p>
        <Button asChild variant="secondary" size="lg" className="w-full text-heading">
          <a href="/">{t('emailConfirm.open')}</a>
        </Button>
      </SignInFrame>
    );
  }
  return (
    <SignInFrame title={t('emailConfirm.title')} testId="email-confirm">
      <Button asChild variant="primary" size="lg" className="w-full text-heading">
        <a href="/">{t('emailConfirm.open')}</a>
      </Button>
    </SignInFrame>
  );
}

export function EmailConfirmScreen() {
  const { token } = useSearch({ from: '/auth/email/confirm' });
  return <EmailConfirmOpen token={token} />;
}
