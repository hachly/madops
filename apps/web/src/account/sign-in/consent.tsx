// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, cn, Label, Notice } from '@mados/ui';
import { useEffect, useMemo, useState } from 'react';
import { visitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import type { RequestFor } from './auth-request.tsx';
import { ProblemNotice, problemOf, SignInFrame, useSecondsLeft, type Problem } from './frame.tsx';

const CAP_CURRENCY = 'USD';

export interface ConsentSubAccount {
  id: string;
  name: string;
}

export function ConsentStep({
  request,
  ticket,
  subAccounts,
  wholeAccount,
  single,
  staff,
  onBack,
}: {
  request: RequestFor;
  ticket: string;
  subAccounts: ConsentSubAccount[];
  wholeAccount: boolean;
  single: boolean;
  staff: boolean;
  onBack: () => void;
}) {
  const { t, setVariant } = useApp();
  useEffect(() => {
    if (!single) return;
    setVariant('single');
    return () => setVariant(null);
  }, [single, setVariant]);
  const client = useMemo(() => visitorClient(null), []);
  const [whole, setWhole] = useState(() => wholeAccount && subAccounts.length !== 1);
  const [chosen, setChosen] = useState<string[]>(() => (subAccounts.length === 1 && subAccounts[0] ? [subAccounts[0].id] : []));
  const [access, setAccess] = useState<'read-draft' | 'full'>('full');
  const [asks, setAsks] = useState(false);
  const [cap, setCap] = useState<number | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  const seconds = useSecondsLeft(problem?.until ?? null);
  const who = request.clientName ?? request.redirectHost ?? request.clientId;

  const toggle = (id: string, on: boolean) => setChosen((now) => (on ? [...new Set([...now, id])] : now.filter((s) => s !== id)));

  const approve = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const done = await client.call('auth.connect.approve', staff ? { ticket } : {
        ticket,
        ...(whole && !single ? { accountScope: true } : single && chosen.length === 0 ? {} : { subAccountIds: chosen }),
        access,
        approvals: asks ? 'ask' : 'at-once',
        ...(cap === null ? {} : { spendingCap: { amountMicros: cap, currency: CAP_CURRENCY } }),
      });
      window.location.assign(done.callbackUrl);
    } catch (error) {
      setProblem(problemOf(error, t('signIn.failedDescription')));
      setBusy(false);
    }
  };

  return (
    <SignInFrame title={t('signIn.consent.title', { who })} testId="sign-in-consent">
      <dl className="flex flex-col gap-1 rounded-lg border border-border bg-surface-subtle p-4" data-testid="consent-client">
        <div className="flex flex-wrap gap-x-2">
          <dt className="text-small text-text-muted">{t('signIn.consent.client')}</dt>
          <dd className="break-all text-body text-text">{request.clientId}</dd>
        </div>
        <div className="flex flex-wrap gap-x-2">
          <dt className="text-small text-text-muted">{t('signIn.consent.returnsTo')}</dt>
          <dd className="break-all text-body text-text">{request.redirectHost ?? t('signIn.consent.unknownHost')}</dd>
        </div>
      </dl>
      {request.verified ? null : request.clientDomain ? (
        <Notice tone="warning" title={t('signIn.consent.fromDomain', { domain: request.clientDomain })} description={t('signIn.consent.fromDomainDescription', { who, domain: request.clientDomain })} data-testid="consent-from-domain" />
      ) : (
        <Notice tone="warning" title={t('signIn.consent.unverified')} description={t('signIn.consent.unverifiedDescription', { who })} data-testid="consent-unverified" />
      )}

      {staff ? <p className="text-body text-text">{t('signIn.consent.cloud')}</p> : <>
      <fieldset className="flex flex-col gap-3">
        <legend className="pb-1 text-body-medium text-text">{t('signIn.consent.subAccounts')}</legend>
        {single ? <p className="text-body text-text" data-testid="consent-business">{t('signIn.consent.business')}</p> : null}
        {single ? null : wholeAccount ? (
          <>
            <label className="flex items-start gap-3">
              <input type="radio" name="consent-reach" className="mt-1" checked={whole} onChange={() => setWhole(true)} data-testid="consent-whole" />
              <span className="flex flex-col">
                <span className="text-body text-text">{t('signIn.consent.whole')}</span>
                <span className="text-small text-text-muted">{t('signIn.consent.wholeHelp')}</span>
              </span>
            </label>
            <label className="flex items-start gap-3">
              <input type="radio" name="consent-reach" className="mt-1" checked={!whole} onChange={() => setWhole(false)} data-testid="consent-chosen" />
              <span className="text-body text-text">{t('signIn.consent.chosen')}</span>
            </label>
          </>
        ) : null}
        {whole || single ? null : (
          <div className={cn('flex flex-col gap-2', wholeAccount && 'ps-6')} data-testid="consent-sub-accounts">
            {subAccounts.length === 0 ? <p className="text-body text-text-secondary">{t('signIn.consent.noSubAccounts')}</p> : null}
            {subAccounts.map((s) => (
              <div key={s.id} className="flex items-center gap-2">
                <Checkbox id={`consent-sub-${s.id}`} checked={chosen.includes(s.id)} onCheckedChange={(on) => toggle(s.id, on === true)} data-testid={`consent-sub-${s.name}`} />
                <Label htmlFor={`consent-sub-${s.id}`} className="text-body text-text">
                  {s.name}
                </Label>
              </div>
            ))}
          </div>
        )}
      </fieldset>

      <fieldset className="flex flex-col gap-3">
        <legend className="pb-1 text-body-medium text-text">{t('signIn.consent.access')}</legend>
        <label className="flex items-start gap-3">
          <input type="radio" name="consent-access" className="mt-1" checked={access === 'read-draft'} onChange={() => setAccess('read-draft')} data-testid="consent-read-draft" />
          <span className="flex flex-col">
            <span className="text-body text-text">{t('signIn.consent.readDraft')}</span>
            <span className="text-small text-text-muted">{t('signIn.consent.readDraftHelp')}</span>
          </span>
        </label>
        <label className="flex items-start gap-3">
          <input type="radio" name="consent-access" className="mt-1" checked={access === 'full'} onChange={() => setAccess('full')} data-testid="consent-full" />
          <span className="flex flex-col">
            <span className="text-body text-text">{t('signIn.consent.full')}</span>
            <span className="text-small text-text-muted">{t('signIn.consent.fullHelp')}</span>
          </span>
        </label>
      </fieldset>

      {access === 'full' ? (
        <fieldset className="flex flex-col gap-3">
          <legend className="pb-1 text-body-medium text-text">{t('assistants.approvals')}</legend>
          <label className="flex items-start gap-3">
            <input type="radio" name="consent-approvals" className="mt-1" checked={!asks} onChange={() => setAsks(false)} data-testid="consent-at-once" />
            <span className="flex flex-col">
              <span className="text-body text-text">{t('assistant.mode.auto')}</span>
              <span className="text-small text-text-muted">{t('assistants.autoHint')}</span>
            </span>
          </label>
          <label className="flex items-start gap-3">
            <input type="radio" name="consent-approvals" className="mt-1" checked={asks} onChange={() => setAsks(true)} data-testid="consent-ask" />
            <span className="flex flex-col">
              <span className="text-body text-text">{t('assistant.mode.ask')}</span>
              <span className="text-small text-text-muted">{t('assistants.askHint')}</span>
            </span>
          </label>
        </fieldset>
      ) : null}

      <div className="flex flex-col gap-1.5">
        <Label htmlFor="consent-cap">{t('signIn.consent.cap')}</Label>
        <MoneyInput id="consent-cap" value={cap} onChange={setCap} currency={CAP_CURRENCY} label={t('signIn.consent.cap')} />
        <p className="text-small text-text-muted">{t('signIn.consent.capHelp')}</p>
      </div>

      </>}
      <ProblemNotice problem={problem} seconds={seconds} />
      <Button size="lg" className="w-full text-heading" type="button" variant="primary" disabled={busy || (!staff && !single && !whole && chosen.length === 0)} onClick={() => void approve()} data-testid="consent-approve">
        {busy ? t('signIn.checking') : t('signIn.consent.approve')}
      </Button>
      <Button size="lg" className="w-full text-heading" type="button" variant="ghost" onClick={onBack}>
        {t('signIn.consent.cancel')}
      </Button>
    </SignInFrame>
  );
}
