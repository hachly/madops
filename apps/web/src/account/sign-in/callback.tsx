// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice, Skeleton } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import { useSession } from '../../api/api-context.tsx';
import { ToolCallError, transportError } from '../../api/tools.ts';
import { writeMemberSession } from '../../api/member-session.ts';
import { finishSignIn, pendingPortal, SignInError } from '../../api/oidc.ts';
import { useApp } from '../../app-context.tsx';
import { SignInFrame } from './frame.tsx';

export function SignInCallback() {
  const { t } = useApp();
  const { setSession } = useSession();
  const navigate = useNavigate();
  const [problem, setProblem] = useState<string | null>(null);
  const started = useRef(false);
  const [portal] = useState(() => pendingPortal()?.slug ?? null);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    finishSignIn(new URLSearchParams(window.location.search))
      .then(({ session, next, portal }) => {
        if (portal !== null) {
          writeMemberSession(portal, session);
          void navigate({ href: next ?? `/portal/${encodeURIComponent(portal)}`, replace: true });
          return;
        }
        setSession(session);
        if (session.operator === true && next?.startsWith('/operator') === true) void navigate({ href: next, replace: true });
        else if (session.operator === true) void navigate({ to: '/operator', replace: true });
        else if (next !== null) window.location.assign(next);
        else void navigate({ to: '/', replace: true });
      })
      .catch((error: unknown) => {
        if (error instanceof SignInError) setProblem(error.reason === 'stale' ? t('signIn.callbackStale') : error.reason === 'no-user' ? t('signIn.callbackNoUser') : (error.detail ?? t('signIn.failedDescription')));
        else setProblem((error instanceof ToolCallError ? error : transportError(true, error)).message);
      });
  }, [navigate, setSession, t]);

  return (
    <SignInFrame title={t('signIn.title')} testId="sign-in-callback">
      {problem === null ? (
        <div className="flex flex-col gap-3" aria-busy="true">
          <p className="text-body text-text-secondary" role="status">
            {t('signIn.finishing')}
          </p>
          <Skeleton className="w-1/2" />
        </div>
      ) : (
        <>
          <Notice tone="danger" title={problem} data-testid="sign-in-problem" />
          {portal === null ? (
            <Link to="/sign-in" className="self-start text-body-medium text-text-accent hover:underline">
              {t('signIn.startAgain')}
            </Link>
          ) : (
            <Link to="/portal/$slug" params={{ slug: portal }} className="self-start text-body-medium text-text-accent hover:underline">
              {t('signIn.startAgain')}
            </Link>
          )}
        </>
      )}
    </SignInFrame>
  );
}
