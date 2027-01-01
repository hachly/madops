// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useState } from 'react';
import { ToolCallError } from '../../api/tools.ts';
import { useApi } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { approvalOf } from '../../shared/sign-in-window.ts';
import { useSignInWait, type SignInPhase } from '../../shared/sign-in-wait.tsx';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { googleProblemOf, type GoogleProblem } from './google-sign-in.ts';

export type SignInProvider = 'gmail' | 'outlook';

export const MAILBOX_READS = ['mailboxes.list'] as const;

export type Mailbox = ToolOutput<'mailboxes.connect'>;

export interface SignInWait {
  provider: SignInProvider;
  problem: string | null;
  google: GoogleProblem | null;
}

class Unavailable extends Error {}

export interface MailboxSignIn {
  waiting: SignInWait | null;
  phase: SignInPhase | null;
  busy: boolean;
  start: (provider: SignInProvider, onConnected: (mailbox: Mailbox, newest: boolean) => void) => void;
  cancel: () => void;
}

export function useMailboxSignIn(): MailboxSignIn {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [waiting, setWaiting] = useState<SignInWait | null>(null);
  const wait = useSignInWait();
  const begin = async (provider: SignInProvider, onConnected: (mailbox: Mailbox, newest: boolean) => void) => {
    const stopped = (problem: string | null, google: GoogleProblem | null = null) => setWaiting({ provider, problem, google });
    stopped(null);
    const outcome = await wait.signIn({
      name: 'mados-mailbox-sign-in',
      type: 'mailbox-sign-in',
      ask: async () => {
        const link = await api.call('mailboxes.sign-in-link', { provider });
        const approval = link.available && link.url !== null ? approvalOf(link.url) : null;
        if (approval === null) throw new Unavailable();
        return approval;
      },
      accept: (data) => data['network'] === provider,
      onBlocked: () => stopped(t('messaging.channels.popupBlocked')),
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') {
      if (provider === 'gmail') return setWaiting((now) => (now?.problem ? now : { provider, problem: null, google: googleProblemOf(outcome) }));
      return setWaiting((now) => (now?.problem ? now : null));
    }
    if (outcome.kind === 'failed') {
      const problem = outcome.error instanceof Unavailable ? t('messaging.email.signInUnavailable') : outcome.error instanceof ToolCallError ? outcome.error.message : String(outcome.error);
      return stopped(problem);
    }
    if (outcome.kind === 'refused') return provider === 'gmail' ? stopped(null, googleProblemOf(outcome)) : stopped(t('messaging.channels.signInNotFinished'));
    const live = wait.connect();
    const done = await change({
      tool: 'mailboxes.connect',
      input: { provider, credentials: { code: outcome.code, state: outcome.state } },
      done: (m) => t('messaging.email.mailboxConnected', { address: m.address }),
      refresh: MAILBOX_READS,
      manage: false,
      onError: (error) => {
        if (live()) stopped(error.message);
        return live();
      },
    });
    const newest = live();
    if (newest) wait.rest();
    if (newest && done.ok) setWaiting(null);
    if (done.ok) onConnected(done.value, newest);
  };
  const cancel = () => {
    wait.stop();
    setWaiting(null);
  };
  return { waiting, phase: wait.phase, busy: wait.busy, start: (provider, onConnected) => void begin(provider, onConnected), cancel };
}
