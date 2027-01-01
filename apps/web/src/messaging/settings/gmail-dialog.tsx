// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice } from '@mados/ui';
import { ExternalLink, KeyRound, LogIn, type LucideIcon } from 'lucide-react';
import { useEffect, useState, type FormEvent, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { BusyIcon, CONNECTING, useSignInWait } from '../../shared/sign-in-wait.tsx';
import { CopyValue } from '../../settings/section.tsx';
import { appPasswordOf, GMAIL_SERVERS, GOOGLE_ADMIN_API_CONTROLS, GOOGLE_APP_PASSWORDS, type GoogleProblem } from './google-sign-in.ts';
import { MAILBOX_READS, type Mailbox, type MailboxSignIn } from './mailbox-sign-in.ts';
import { isEmailShaped } from '@mados/shared';

export interface GoogleLink {
  available: boolean;
  clientId: string | null;
  googleAppName: string | null;
}

function Way({ icon, description, action, testId }: { icon: LucideIcon; description: string; action: ReactNode; testId: string }) {
  return (
    <div className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3" data-testid={testId}>
      <div className="flex items-start gap-3">
        <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-chip text-text-secondary">
          <Icon icon={icon} size="sm" />
        </span>
        <span className="min-w-0 text-small text-text-secondary">{description}</span>
      </div>
      <div className="mt-auto flex">{action}</div>
    </div>
  );
}

function AdminApproval({ clientId, appName, open }: { clientId: string; appName: string | null; open: boolean }) {
  const { t, brand } = useApp();
  const product = brand.name;
  const steps = ['messaging.email.gmail.adminStep1', 'messaging.email.gmail.adminStep2', 'messaging.email.gmail.adminStep3', 'messaging.email.gmail.adminStep4', 'messaging.email.gmail.adminStep5'] as const;
  return (
    <details key={open ? 'open' : 'closed'} open={open} className="rounded-md border border-border" data-testid="gmail-admin-approval">
      <summary className="cursor-pointer px-3 py-2 text-body-medium text-text">{t('messaging.email.gmail.adminSummary', { product })}</summary>
      <div className="flex flex-col gap-3 border-t border-border px-3 py-3">
        <p className="text-small text-text-secondary">{t('messaging.email.gmail.adminIntro', { product })}</p>
        {appName ? (
          <p className="text-small text-text" data-testid="gmail-admin-app-name">
            {t('google.disclosure.appName', { name: appName })}
          </p>
        ) : null}
        <div className="flex flex-col gap-1">
          <span className="text-small text-text-muted">{t('messaging.email.gmail.clientId')}</span>
          <CopyValue wrap value={clientId} copyLabel={t('messaging.email.gmail.copyClientId')} copiedLabel={t('messaging.email.copied')} data-testid="gmail-client-id" />
        </div>
        <div className="flex">
          <Button asChild size="sm" variant="secondary">
            <a href={GOOGLE_ADMIN_API_CONTROLS} target="_blank" rel="noopener noreferrer" data-testid="gmail-admin-open">
              <Icon icon={ExternalLink} size="sm" />
              {t('messaging.email.gmail.adminOpen')}
            </a>
          </Button>
        </div>
        <ol className="flex list-decimal flex-col gap-1 ps-5 text-small text-text">
          {steps.map((step) => (
            <li key={step}>{t(step, { product })}</li>
          ))}
        </ol>
      </div>
    </details>
  );
}

function Stopped({ google, problem, onRetry, onPassword }: { google: GoogleProblem | null; problem: string | null; onRetry: () => void; onPassword: () => void }) {
  const { t, brand } = useApp();
  const product = brand.name;
  const retry = (
    <Button size="sm" variant="secondary" onClick={onRetry} data-testid="gmail-retry">
      {t('records.retry')}
    </Button>
  );
  if (problem !== null) return <Notice tone="danger" title={t('messaging.email.gmail.notConnected')} description={problem} action={retry} data-testid="gmail-problem" />;
  if (google === null) return null;
  if (google.kind === 'org-blocked') {
    return <Notice tone="warning" title={t('messaging.email.gmail.orgBlocked', { product })} description={t('messaging.email.gmail.orgBlockedHint')} action={retry} data-testid="gmail-org-blocked" />;
  }
  if (google.kind === 'org-only') {
    const password = (
      <Button size="sm" variant="secondary" onClick={onPassword}>
        {t('messaging.email.gmail.usePassword')}
      </Button>
    );
    return <Notice tone="warning" title={t('messaging.email.gmail.orgOnly')} description={t('messaging.email.gmail.orgOnlyHint')} action={password} data-testid="gmail-org-only" />;
  }
  if (google.kind === 'not-finished') {
    return <Notice tone="info" title={t('messaging.email.gmail.notFinished')} description={t('messaging.email.gmail.notFinishedHint', { product })} action={retry} data-testid="gmail-not-finished" />;
  }
  return (
    <Notice
      tone="danger"
      title={t('messaging.email.gmail.notConnected')}
      description={
        <>
          {t('messaging.email.gmail.otherHint')}
          {google.detail ? (
            <details className="mt-1">
              <summary className="cursor-pointer text-caption text-text-secondary">{t('messaging.email.gmail.details')}</summary>
              <pre className="mt-1 overflow-auto rounded-md bg-surface-subtle p-2 font-mono text-mono-small whitespace-pre-wrap text-text">{google.detail}</pre>
            </details>
          ) : null}
        </>
      }
      action={retry}
      data-testid="gmail-other"
    />
  );
}

function AppPasswordForm({ onBack, onDone, onCancel }: { onBack: (() => void) | null; onDone: (mailbox: Mailbox, newest: boolean) => void; onCancel: () => void }) {
  const { t, brand } = useApp();
  const { change } = useSettingsChange();
  const [address, setAddress] = useState('');
  const [password, setPassword] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const wait = useSignInWait();
  const ready = isEmailShaped(address.trim()) && appPasswordOf(password) !== '';
  const connect = async (event: FormEvent) => {
    event.preventDefault();
    if (!ready || wait.busy) return;
    setProblem(null);
    const live = wait.connect();
    const done = await change({
      tool: 'mailboxes.connect',
      input: { provider: 'imap', credentials: { ...GMAIL_SERVERS, username: address.trim(), password: appPasswordOf(password) } },
      done: (m) => t('messaging.email.mailboxConnected', { address: m.address }),
      refresh: MAILBOX_READS,
      manage: false,
      onError: (error) => {
        if (live()) setProblem(error.message);
        return live();
      },
    });
    if (done.ok) onDone(done.value, live());
    if (live()) wait.rest();
  };
  return (
    <form className="flex flex-col gap-3" onSubmit={(e) => void connect(e)} data-testid="gmail-app-password">
      <FieldRow label={t('messaging.email.gmail.address')} htmlFor="gmail-address">
        <Input id="gmail-address" type="email" autoComplete="email" placeholder={t('messaging.email.gmail.addressPlaceholder')} value={address} onChange={(e) => setAddress(e.target.value)} data-testid="gmail-address" />
      </FieldRow>
      <FieldRow label={t('messaging.email.gmail.appPassword')} htmlFor="gmail-password">
        <Input id="gmail-password" type="password" autoComplete="new-password" spellCheck={false} placeholder={t('messaging.email.gmail.appPasswordPlaceholder')} value={password} onChange={(e) => setPassword(e.target.value)} data-testid="gmail-password" />
      </FieldRow>
      <p className="text-small text-text-secondary">
        {t('messaging.email.gmail.appPasswordHelp', { product: brand.name })}{' '}
        <a href={GOOGLE_APP_PASSWORDS} target="_blank" rel="noopener noreferrer" className="text-text-accent underline" data-testid="gmail-app-passwords-link">
          {t('messaging.email.gmail.createAppPassword')}
        </a>
      </p>
      {problem ? <Notice tone="danger" title={t('messaging.email.refused')} description={problem} data-testid="gmail-password-problem" /> : null}
      <div className="flex flex-wrap items-center justify-between gap-2">
        {onBack ? (
          <Button variant="ghost" onClick={onBack}>
            {t('messaging.email.gmail.back')}
          </Button>
        ) : (
          <span />
        )}
        <span className="flex gap-2">
          <Button variant="ghost" onClick={onCancel}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" type="submit" disabled={!ready || wait.busy} aria-busy={wait.busy || undefined} data-testid="gmail-password-connect">
            <BusyIcon busy={wait.busy} />
            {t('messaging.email.connect')}
          </Button>
        </span>
      </div>
    </form>
  );
}

export function GmailDialog({ open, onOpenChange, onConnected, link, signIn, askGoogle }: { open: boolean; onOpenChange: (open: boolean) => void; onConnected: (mailbox: Mailbox) => void; link: GoogleLink | null; signIn: MailboxSignIn; askGoogle: (go: () => void) => void }) {
  const { t, brand } = useApp();
  const product = brand.name;
  const offered = link?.available === true;
  const [picked, setView] = useState<'choose' | 'password' | null>(null);
  useEffect(() => {
    if (open) setView(null);
  }, [open]);
  const view = picked ?? (offered ? 'choose' : 'password');
  const wait = signIn.waiting?.provider === 'gmail' ? signIn.waiting : null;
  const signingIn = wait !== null && wait.problem === null && wait.google === null;
  const suggestPassword = wait?.google?.kind === 'not-finished' || wait?.google?.kind === 'org-only';
  const close = () => {
    if (wait !== null) signIn.cancel();
    onOpenChange(false);
  };
  const connected = (mailbox: Mailbox, newest = true) => {
    if (newest) onOpenChange(false);
    onConnected(mailbox);
  };
  const google = () => askGoogle(() => signIn.start('gmail', connected));
  const password = () => {
    if (wait !== null) signIn.cancel();
    setView('password');
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? onOpenChange(true) : close())}>
      <DialogContent title={t('messaging.email.gmail.title')} description={view === 'password' && !offered ? t('messaging.email.gmail.passwordDescription') : undefined} closeLabel={t('shell.close')} data-testid="gmail-dialog">
        {view === 'password' ? (
          <AppPasswordForm onBack={offered ? () => setView('choose') : null} onDone={connected} onCancel={close} />
        ) : (
          <div className="flex flex-col gap-3">
            <div className="grid gap-3 sm:grid-cols-2">
              <Way
                icon={LogIn}
                description={t('messaging.email.gmail.googleHint', { product })}
                testId="gmail-way-google"
                action={
                  <Button variant={suggestPassword ? 'secondary' : 'primary'} disabled={signingIn} aria-busy={signIn.busy || undefined} onClick={google} data-testid="gmail-sign-in">
                    <BusyIcon busy={signIn.busy} />
                    {t('messaging.email.gmail.signIn')}
                  </Button>
                }
              />
              <Way
                icon={KeyRound}
                description={t('messaging.email.gmail.passwordHint')}
                testId="gmail-way-password"
                action={
                  <Button variant={suggestPassword ? 'primary' : 'secondary'} onClick={password} data-testid="gmail-use-password">
                    {t('messaging.email.gmail.usePassword')}
                  </Button>
                }
              />
            </div>
            {signingIn ? (
              <Notice
                tone="info"
                title={t('messaging.email.signingIn', { provider: t('messaging.email.provider.gmail') })}
                description={t(signIn.phase === 'connecting' ? CONNECTING : 'messaging.email.signingInHint')}
                action={
                  <Button size="sm" variant="ghost" onClick={signIn.cancel}>
                    {t('records.cancel')}
                  </Button>
                }
                data-testid="gmail-signing-in"
              />
            ) : wait !== null ? (
              <Stopped google={wait.google} problem={wait.problem} onRetry={google} onPassword={password} />
            ) : null}
            {link?.clientId ? <AdminApproval clientId={link.clientId} appName={link.googleAppName} open={wait?.google?.kind === 'org-blocked'} /> : null}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
