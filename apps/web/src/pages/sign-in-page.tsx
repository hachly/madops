// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Card, Notice, Skeleton } from '@mados/ui';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { AuthRequestSignIn } from '../account/sign-in/auth-request.tsx';
import { SignInFrame } from '../account/sign-in/frame.tsx';
import { useSession } from '../api/api-context.tsx';
import { devSignIn, devSignInAvailable, devUsers, type DevUser } from '../api/dev-sign-in.ts';
import { keepHandover, keptPage, portalRequestPage, signInInfo, startSignIn } from '../api/oidc.ts';
import { useApp } from '../app-context.tsx';

export function SignInPage() {
  const { authRequest, next, handover, connect } = useSearch({ from: '/sign-in' });
  if (authRequest !== undefined) {
    const portal = portalRequestPage(authRequest);
    if (portal !== null) return <ToPortal href={portal} />;
    return <AuthRequestSignIn authRequest={authRequest} />;
  }
  return <StartSignIn next={next ?? null} handover={handover ?? null} connect={connect ?? null} />;
}

function ToPortal({ href }: { href: string }) {
  const navigate = useNavigate();
  useEffect(() => {
    void navigate({ href, replace: true });
  }, [href, navigate]);
  return null;
}

function StartSignIn({ next, handover, connect }: { next: string | null; handover: string | null; connect: string | null }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const [mode, setMode] = useState<'starting' | 'dev' | 'unavailable' | 'failed'>('starting');

  useEffect(() => {
    let live = true;
    if (handover !== null) keepHandover(handover);
    const page = next ?? (handover === null ? null : keptPage());
    signInInfo()
      .then(async (info) => {
        if (!live) return;
        if (info !== null && connect !== null && handover !== null && info.connectHost) {
          window.location.replace(`https://${info.connectHost}/oauth/mcp/continue?request=${encodeURIComponent(connect)}&workspace=${encodeURIComponent(window.location.host)}`);
        } else if (info !== null) await startSignIn(info, page, null, (path) => void navigate({ href: path, replace: true }));
        else setMode(devSignInAvailable ? 'dev' : 'unavailable');
      })
      .catch(() => {
        if (live) setMode('failed');
      });
    return () => {
      live = false;
    };
  }, [next, handover, connect, navigate]);

  if (mode === 'dev') return <DevSignIn next={next} />;
  return (
    <SignInFrame title={t('signIn.title')} testId="sign-in">
      {mode === 'starting' ? (
        <div className="flex flex-col gap-3" aria-busy="true">
          <p className="text-body text-text-secondary" role="status">
            {t('signIn.starting')}
          </p>
          <Skeleton className="w-1/2" />
        </div>
      ) : mode === 'unavailable' ? (
        <Notice title={t('signIn.unavailable')} description={t('signIn.unavailableDescription')} data-testid="sign-in-unavailable" />
      ) : (
        <Notice tone="danger" title={t('signIn.failedDescription')} data-testid="sign-in-problem" />
      )}
    </SignInFrame>
  );
}

function DevSignIn({ next }: { next: string | null }) {
  const { t } = useApp();
  const { setSession } = useSession();
  const navigate = useNavigate();
  const [users, setUsers] = useState<DevUser[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    devUsers()
      .then(setUsers)
      .catch((error: Error) => setProblem(error.message));
  }, []);

  const signIn = async (user: DevUser) => {
    setProblem(null);
    try {
      const session = await devSignIn(user);
      setSession(session);
      const first = session.subAccounts[0];
      if (next && next.startsWith('/s/')) window.location.assign(next);
      else if (first) void navigate({ to: '/s/$subAccountId/$module', params: { subAccountId: first.id, module: 'home' } });
      else setProblem(t('signIn.noSubAccounts'));
    } catch (error) {
      setProblem((error as Error).message);
    }
  };

  return (
    <SignInFrame title={t('signIn.title')} testId="sign-in">
      <Notice title={t('signIn.devTitle')} />
      {problem ? <Notice tone="danger" title={problem} /> : null}
      <Card title={t('signIn.choose')}>
        {users === null && !problem ? (
          <div className="flex flex-col gap-3 p-3">
            <Skeleton className="w-1/2" />
            <Skeleton className="w-2/3" />
          </div>
        ) : (
          <ul className="flex flex-col p-1">
            {users?.map((user) => (
              <li key={user.id}>
                <Button variant="ghost" className="h-row w-full justify-start gap-3 px-2" onClick={() => void signIn(user)} data-user={user.name}>
                  <Avatar name={user.name} size={22} />
                  <span className="flex-1 truncate text-start text-body-medium text-text">{user.name}</span>
                  <span className="truncate text-small text-text-muted">{user.subAccounts.map((s) => s.name).join(', ')}</span>
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </SignInFrame>
  );
}
