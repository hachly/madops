// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Label } from '@mados/ui';
import { LoaderCircle, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApp } from '../app-context.tsx';
import { openSignInWindow, type Approval, type SignInOutcome, type SignInWindow } from './sign-in-window.ts';

export const CONNECTING = 'ai.agent.test.call.state.connecting';

export type SignInPhase = 'opening' | 'window' | 'connecting';

export function useSignInWait() {
  const [phase, setPhase] = useState<SignInPhase | null>(null);
  const [blocked, setBlocked] = useState(false);
  const current = useRef<SignInWindow | null>(null);
  const attempt = useRef(0);
  useEffect(
    () => () => {
      attempt.current++;
      current.current?.cancel();
    },
    [],
  );
  const newest = () => {
    const mine = attempt.current;
    return () => mine === attempt.current;
  };
  const stop = () => {
    attempt.current++;
    current.current?.cancel();
    current.current = null;
    setPhase(null);
    setBlocked(false);
  };
  const open = () => {
    stop();
    setPhase('opening');
    return newest();
  };
  const connect = () => {
    setPhase('connecting');
    return newest();
  };
  const signIn = async <A extends Approval>(options: Parameters<typeof openSignInWindow<A>>[0]): Promise<SignInOutcome | null> => {
    open();
    const mine = openSignInWindow<A>({
      ...options,
      onAsked: (approval) => {
        if (current.current !== mine) return;
        setPhase('window');
        options.onAsked?.(approval);
      },
      onBlocked: (url) => {
        if (current.current !== mine) return;
        setPhase(null);
        setBlocked(true);
        options.onBlocked?.(url);
      },
    });
    current.current = mine;
    const outcome = await mine.result;
    if (current.current !== mine) return null;
    current.current = null;
    setPhase(null);
    setBlocked(false);
    return outcome;
  };
  return { phase, busy: phase === 'opening' || phase === 'connecting', blocked, open, connect, signIn, rest: () => setPhase(null), stop };
}

type SignInWait = ReturnType<typeof useSignInWait>;

export function BusyIcon({ busy, icon }: { busy: boolean; icon?: LucideIcon }) {
  const shown = busy ? LoaderCircle : icon;
  return shown ? <Icon icon={shown} size="sm" className={busy ? 'animate-spin' : undefined} /> : null;
}

function SignInLine({ wait, link }: { wait: SignInWait; link: string }) {
  const { t } = useApp();
  if (wait.phase !== null)
    return (
      <p className="flex items-center gap-2 text-body text-text-muted" role="status">
        <BusyIcon busy />
        {t(wait.phase === 'connecting' ? CONNECTING : 'marketing.accounts.waitingSignIn')}
      </p>
    );
  if (!wait.blocked) return null;
  return (
    <p className="text-body text-text-muted">
      {t('marketing.accounts.signInBlocked')}{' '}
      <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
        {t('marketing.accounts.openSignIn')}
      </a>
    </p>
  );
}

export function SignInWaiting({ wait, link, code, onCode, onFinish, finish, testId }: { wait: SignInWait; link: string; code: string; onCode: (code: string) => void; onFinish: () => void; finish: string; testId: string }) {
  const { t, brand } = useApp();
  return (
    <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid={`${testId}-waiting`}>
      <SignInLine wait={wait} link={link} />
      <details open={wait.blocked}>
        <summary>{t('marketing.accounts.returnHelp')}</summary>
        <form
          className="mt-2 flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            onFinish();
          }}
        >
          <Label htmlFor={`${testId}-return-address`}>{t('marketing.accounts.returnAddress', { product: brand.name })}</Label>
          <Input id={`${testId}-return-address`} type="url" autoComplete="off" value={code} onChange={(e) => onCode(e.target.value)} data-testid={`${testId}-return-address`} />
          <Button type="submit" disabled={!code.trim() || wait.busy} data-testid={`${testId}-return-finish`}>
            {finish}
          </Button>
        </form>
      </details>
    </div>
  );
}
