// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isWholeMinor } from '@mados/shared/money';
import { Button, Checkbox, Icon, Input, Label, Notice, Switch } from '@mados/ui';
import { HandCoins, X } from 'lucide-react';
import { useState } from 'react';
import { useSession, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { ReadState, useMoney } from '../common.tsx';
import { useSubAccountCurrency } from './commerce-data.ts';
import { CurrencyWait } from './invoice-preview.tsx';
import { FEE_METHODS, type FeeMethod, bpsOfPercent, feeFor, percentOfBps } from './processing-fee.ts';

type Fee = ToolOutput<'payments.processing-fees.get'>['fees'][number];

const SAMPLE_MICROS = 100_000_000;

const noteKey = (userId: string) => `madops.processing-fee-note.${userId}`;

function putAway(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function ProcessingFeesSection() {
  const { t } = useApp();
  const { session } = useSession();
  const read = useToolQuery('payments.processing-fees.get', {});
  const place = useSubAccountCurrency();
  const placeCurrency = place.currency;
  const key = noteKey(session?.userId ?? '');
  const [away, setAway] = useState(() => putAway(key));
  const [warnings, setWarnings] = useState<string[]>([]);
  const note = warnings.length > 0 ? warnings.join(' ') : (read.data?.notice ?? '');
  const dismiss = () => {
    try {
      localStorage.setItem(key, note);
    } catch {
    }
    setAway(note);
    setWarnings([]);
  };
  return (
    <SettingsSection width="form" data-testid="payment-processing-fees">
      <SectionHeader title={t('settings.section.payment-processing-fees')} description={t('settings.section.payment-processing-fees.description')} />
      <ReadOnlyNotice />
      {note !== '' && (warnings.length > 0 || note !== away) ? (
        <Notice
          tone={warnings.length > 0 ? 'warning' : 'info'}
          title={t('money.fees.noteTitle')}
          description={note}
          action={
            <Button size="icon-sm" variant="ghost" aria-label={t('money.fees.dismiss')} onClick={dismiss} data-testid="processing-fees-note-dismiss">
              <Icon icon={X} size="sm" />
            </Button>
          }
          data-testid="processing-fees-note"
        />
      ) : null}
      <ReadState query={read} empty={(d) => d.fees.length === 0} icon={HandCoins} emptyTitle={t('money.fees.none')} emptyDescription={t('money.fees.noneDescription')} testId="processing-fees">
        {(d) =>
          placeCurrency === null ? (
            <CurrencyWait error={place.error} retry={place.retry} />
          ) : (
            <>
              {d.fees.map((fee) => (
                <FeeForm key={JSON.stringify(fee)} saved={fee} placeCurrency={placeCurrency} onWarnings={setWarnings} />
              ))}
            </>
          )
        }
      </ReadState>
    </SettingsSection>
  );
}

function FeeForm({ saved, placeCurrency, onWarnings }: { saved: Fee; placeCurrency: string; onWarnings: (warnings: string[]) => void }) {
  const { t } = useApp();
  const money = useMoney();
  const providers = useToolQuery('payments.providers.list', {});
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const [on, setOn] = useState(saved.on);
  const [percent, setPercent] = useState(percentOfBps(saved.basisPoints));
  const [flat, setFlat] = useState<number | null>(saved.flat?.amountMicros ?? null);
  const [methods, setMethods] = useState<FeeMethod[]>(saved.methods);
  const [error, setError] = useState<ToolCallError | null>(null);
  const id = saved.paymentAccountId;
  const providerTitle = providers.data?.providers.find((p) => p.id === saved.provider)?.title ?? saved.provider;
  const name = saved.label ?? providerTitle;
  const currency = saved.flat?.currency ?? placeCurrency;
  const bps = bpsOfPercent(percent);
  const flatMicros = flat === null || flat === 0 ? null : flat;
  const flatBad = flatMicros !== null && (flatMicros < 0 || !isWholeMinor(flatMicros, currency));
  const offered = FEE_METHODS.filter((m) => saved.offers.includes(m) || saved.methods.includes(m));
  const changed = {
    on: on !== saved.on,
    basisPoints: bps !== null && bps !== saved.basisPoints,
    flat: flatMicros !== (saved.flat?.amountMicros ?? null),
    methods: methods.length !== saved.methods.length || methods.some((m) => !saved.methods.includes(m)),
  };
  const needsAmount = on && (bps ?? 0) === 0 && flatMicros === null;
  const ready = !readOnly && Object.values(changed).some(Boolean) && bps !== null && !flatBad && methods.length > 0 && !needsAmount;
  const example = bps !== null && !flatBad ? feeFor({ basisPoints: bps, flat: flatMicros === null ? null : { amountMicros: flatMicros, currency }, methods: ['card'] }, SAMPLE_MICROS, currency, 'card') : null;
  const pick = (m: FeeMethod, checked: boolean) => setMethods(checked ? FEE_METHODS.filter((x) => x === m || methods.includes(x)) : methods.filter((x) => x !== m));
  const save = () => {
    if (!ready) return;
    setError(null);
    const input: ToolInput<'payments.processing-fees.update'> = {
      paymentAccountId: id,
      ...(changed.on ? { on } : {}),
      ...(changed.basisPoints && bps !== null ? { basisPoints: bps } : {}),
      ...(changed.flat ? { flat: flatMicros === null ? null : { amountMicros: flatMicros, currency } } : {}),
      ...(changed.methods ? { methods } : {}),
    };
    void change({
      tool: 'payments.processing-fees.update',
      input,
      manage: true,
      done: () => t('money.fees.saved', { account: name }),
      refresh: ['payments.processing-fees.get'],
      apply: (result) => onWarnings(result.warnings),
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  };
  return (
    <form
      className="contents"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <SettingsCard
        title={name}
        description={saved.label ? providerTitle : undefined}
        data-testid={`processing-fee-${id}`}
        footer={
          <Button variant="primary" type="submit" disabled={!ready} data-testid={`processing-fee-save-${id}`}>
            {t('money.product.save')}
          </Button>
        }
      >
        <SettingsCardBody>
          {error ? <Notice tone="danger" className="sm:col-span-2" title={t('settings.refusedTitle')} description={error.message} /> : null}
          <SettingsToggle
            htmlFor={`fee-${id}-on`}
            label={t('money.fees.on')}
            hint={t('money.fees.onHint')}
            control={<Switch id={`fee-${id}-on`} checked={on} onCheckedChange={setOn} disabled={readOnly} data-testid={`processing-fee-on-${id}`} />}
          />
          <SettingsField
            label={t('money.fees.percent')}
            htmlFor={`fee-${id}-percent`}
            hint={t('money.fees.percentHint')}
            half
            error={error?.fieldMessage('basisPoints') ?? (bps === null ? t('money.fees.badPercent') : needsAmount ? t('money.fees.needAmount') : null)}
          >
            <Input id={`fee-${id}-percent`} inputMode="decimal" value={percent} disabled={readOnly} onChange={(e) => setPercent(e.target.value)} data-testid={`processing-fee-percent-${id}`} />
          </SettingsField>
          <SettingsField label={t('money.fees.flat')} htmlFor={`fee-${id}-flat`} hint={t('money.fees.flatHint', { currency })} half error={error?.fieldMessage('flat') ?? (flatBad ? t('money.fees.badFlat', { currency }) : null)}>
            <MoneyInput id={`fee-${id}-flat`} value={flat} onChange={setFlat} currency={currency} disabled={readOnly} />
          </SettingsField>
          <SettingsField label={t('money.fees.methods')} hint={t('money.fees.methodsHint')} error={error?.fieldMessage('methods') ?? (methods.length === 0 ? t('money.fees.needMethod') : null)}>
            <div className="flex flex-wrap gap-x-5 gap-y-2" data-testid={`processing-fee-methods-${id}`}>
              {offered.map((m) => (
                <div key={m} className="flex items-center gap-2">
                  <Checkbox id={`fee-${id}-${m}`} checked={methods.includes(m)} disabled={readOnly} onCheckedChange={(v) => pick(m, v === true)} data-testid={`processing-fee-method-${id}-${m}`} />
                  <Label htmlFor={`fee-${id}-${m}`}>{t(`money.method.${m}` as MessageKey)}</Label>
                </div>
              ))}
            </div>
          </SettingsField>
          {example ? (
            <p className="text-small text-text-muted sm:col-span-2" data-testid={`processing-fee-example-${id}`}>
              {t('money.fees.example', { amount: money({ amountMicros: SAMPLE_MICROS, currency }), fee: money(example) })}
            </p>
          ) : null}
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}
