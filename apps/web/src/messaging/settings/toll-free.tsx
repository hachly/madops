// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard } from '../../settings/section.tsx';
import { ProviderText } from '../../shared/provider-text.tsx';
import { useCaseText } from './a2p-campaigns.tsx';
import { useDraft } from '../../shared/drafts.ts';
import { registrationOf } from './known-business.ts';
import { StatusBadge } from './phone-status.tsx';
import { displayPhone } from '@mados/shared/phone';
import { useWholeList } from '../../shared/pages.tsx';

type PhoneNumber = ToolOutput<'phone-numbers.list'>['numbers'][number];

const USE_CASES = ['customer-care', 'appointment-reminders', 'notifications', 'delivery-notifications', 'marketing', 'two-factor'] as const;
const READS = ['phone-numbers.list'] as const;

interface TollFreeDraft {
  useCase: string;
  samples: string;
  optIn: string;
  privacy: string;
  terms: string;
  registrationNumber: string;
  proof: string;
}

function TollFreeDialog({ number, onClose }: { number: PhoneNumber; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { subAccountId } = useParams({ strict: false });
  const draft = useDraft<TollFreeDraft>(`toll-free:${number.id}`);
  const was = draft.start;
  const [useCase, setUseCase] = useState(was?.useCase ?? 'customer-care');
  const [samples, setSamples] = useState(was?.samples ?? '');
  const [optIn, setOptIn] = useState(was?.optIn ?? '');
  const [privacy, setPrivacy] = useState(was?.privacy ?? '');
  const [terms, setTerms] = useState(was?.terms ?? '');
  const [registrationNumber, setRegistrationNumber] = useState(was?.registrationNumber ?? '');
  const [proof, setProof] = useState(was?.proof ?? '');
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    draft.keep({ useCase, samples, optIn, privacy, terms, registrationNumber, proof });
  }, [useCase, samples, optIn, privacy, terms, registrationNumber, proof]);
  const businesses = useWholeList('sending-businesses.list', 'sendingBusinesses', was === undefined ? {} : null).data;
  useEffect(() => {
    const business = businesses?.sendingBusinesses.find((b) => subAccountId !== undefined && b.subAccountIds.includes(subAccountId));
    const known = registrationOf(business?.country ?? number.country, business?.companyNumber ?? null, business?.taxId ?? null)?.number ?? null;
    if (known !== null) setRegistrationNumber((now) => (now.trim() === '' ? known : now));
  }, [businesses]);
  const lines = samples.split('\n').map((s) => s.trim()).filter(Boolean);
  const proofs = proof.split(/\s+/).map((l) => l.trim()).filter(Boolean);
  const ready = lines.length > 0 && optIn.trim() !== '' && proofs.length > 0;
  const fixing = number.tollFree?.status === 'rejected';
  const send = async () => {
    setProblem(null);
    const done = await change({
      tool: 'toll-free.verify',
      input: {
        id: number.id,
        useCase,
        samples: lines,
        optIn: optIn.trim(),
        ...(privacy.trim() ? { privacyPolicyUrl: privacy.trim() } : {}),
        ...(terms.trim() ? { termsUrl: terms.trim() } : {}),
        ...(registrationNumber.trim() ? { business: { registrationNumber: registrationNumber.trim() } } : {}),
        optInProof: proofs,
      },
      done: (v) => t(v.status === 'rejected' ? 'messaging.tollFree.refusedNow' : 'messaging.tollFree.sent', { number: displayPhone(number.number) }),
      refresh: READS,
      undoable: false,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (!done.ok) return;
    if (done.value.status === 'rejected') {
      setProblem(done.value.rejectionReason ?? t('messaging.tollFree.noReason'));
      return;
    }
    draft.clear();
    onClose();
  };
  const text = (id: string, label: MessageKey, value: string, set: (v: string) => void, hint?: MessageKey) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Textarea id={id} value={value} onChange={(e) => set(e.target.value)} className="min-h-16" {...(hint ? { placeholder: t(hint) } : {})} />
    </FieldRow>
  );
  const link = (id: string, label: MessageKey, value: string, set: (v: string) => void) => (
    <FieldRow label={t(label)} htmlFor={id}>
      <Input id={id} type="url" inputMode="url" value={value} onChange={(e) => set(e.target.value)} placeholder={t('messaging.phone.linkPlaceholder')} />
    </FieldRow>
  );
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t(fixing ? 'messaging.tollFree.fixTitle' : 'messaging.tollFree.title', { number: displayPhone(number.number) })} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3" data-testid="toll-free-form">
          {fixing && number.tollFree?.rejectionReason ? <Notice tone="danger" title={t('messaging.tollFree.rejected')} description={<ProviderText message={number.tollFree.rejectionReason} />} /> : null}
          <FieldRow label={t('messaging.phone.useCase')} htmlFor="toll-free-use">
            <Select value={useCase} onValueChange={setUseCase}>
              <SelectTrigger id="toll-free-use">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {USE_CASES.map((u) => (
                  <SelectItem key={u} value={u}>
                    {t(useCaseText(u))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {text('toll-free-samples', 'messaging.phone.samples', samples, setSamples, 'messaging.tollFree.samplesPlaceholder')}
          {text('toll-free-optin', 'messaging.phone.optIn', optIn, setOptIn)}
          {link('toll-free-privacy', 'messaging.phone.privacyPolicyUrl', privacy, setPrivacy)}
          {link('toll-free-terms', 'messaging.phone.termsUrl', terms, setTerms)}
          <FieldRow label={t('messaging.tollFree.proof')} htmlFor="toll-free-proof">
            <Textarea id="toll-free-proof" value={proof} onChange={(e) => setProof(e.target.value)} className="min-h-16" placeholder={t('messaging.tollFree.proofPlaceholder')} />
            <p className="pt-1 text-small text-text-muted">{t('messaging.tollFree.proofHint')}</p>
          </FieldRow>
          <FieldRow label={t('messaging.tollFree.registrationNumber')} htmlFor="toll-free-registration">
            <Input id="toll-free-registration" value={registrationNumber} onChange={(e) => setRegistrationNumber(e.target.value)} />
            <p className="pt-1 text-small text-text-muted">{t('messaging.tollFree.registrationNumberHint')}</p>
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.phone.refused')} description={<ProviderText message={problem} />} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void send()} data-testid="toll-free-send">
              {t(fixing ? 'messaging.phone.resubmit' : 'messaging.phone.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function TollFreeVerification({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const list = useToolQuery('phone-numbers.list', {});
  const [open, setOpen] = useState<string | null>(null);
  const numbers = (list.data?.numbers ?? []).filter((n) => n.type === 'toll-free' && n.status === 'active' && n.abilities.includes('sms') && n.source !== 'own-provider');
  if (numbers.length === 0) return null;
  const opened = numbers.find((n) => n.id === open) ?? null;
  return (
    <SettingsCard title={t('messaging.tollFree.list')} description={t('messaging.tollFree.listHint')} data-testid="toll-free">
      <ul className="flex flex-col divide-y divide-border">
        {numbers.map((n) => {
          const state = n.tollFree?.status ?? null;
          return (
            <li key={n.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-6 py-3" data-testid="toll-free-number" data-status={state ?? 'none'}>
              <span className="text-body-medium text-text"><bdi>{displayPhone(n.number)}</bdi></span>
              {state === null ? <span className="text-small text-text-muted">{t('messaging.tollFree.notSent')}</span> : <StatusBadge status={state} />}
              {state === 'rejected' && n.tollFree?.rejectionReason ? (
                <span className="basis-full text-small text-danger">
                  <ProviderText message={n.tollFree.rejectionReason} />
                </span>
              ) : null}
              {state === null || state === 'rejected' ? (
                <Button size="sm" className="ms-auto" disabled={readOnly} onClick={() => setOpen(n.id)} data-testid="toll-free-open">
                  {t(state === 'rejected' ? 'messaging.phone.resubmit' : 'messaging.tollFree.start')}
                </Button>
              ) : null}
            </li>
          );
        })}
      </ul>
      {opened ? <TollFreeDialog key={opened.id} number={opened} onClose={() => setOpen(null)} /> : null}
    </SettingsCard>
  );
}
