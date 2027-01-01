// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Notice, Switch, Textarea } from '@mados/ui';
import { useState, type FormEvent, type ReactNode } from 'react';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsToggle } from '../../settings/section.tsx';
import { bpsOf, lateFeeDraftOf, LateFeeField, lateFeeInput, newLateFee, newTips, percentText, tipsDraftOf, TipsField, tipsInput, type LateFeeDraft, type TipsDraft } from './invoice-terms.tsx';
import { PictureInput } from '../picture-input.tsx';
import { PAYMENT_READS } from './types.ts';

type Settings = ToolOutput<'payments.settings.get'>;
type Invoicing = Settings['invoicing'];
type InvoicingInput = NonNullable<ToolInput<'payments.settings.update'>['invoicing']>;

const blank = (v: string | null): string => v ?? '';
const orNull = (v: string): string | null => (v.trim() === '' ? null : v.trim());
const wholeOrNull = (v: string): number | null | undefined => (v.trim() === '' ? null : /^\d+$/.test(v.trim()) ? Number(v.trim()) : undefined);

function useCardSave() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async (input: ToolInput<'payments.settings.update'>) => {
    setError(null);
    setBusy(true);
    await change({
      tool: 'payments.settings.update',
      input,
      manage: true,
      done: () => t('money.invoiceSettings.saved'),
      refresh: PAYMENT_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
  };
  return { save, error, busy, readOnly: refused !== null, field: (path: string) => error?.fieldMessage(path) ?? null };
}

function Card({ title, testId, dirty, ready = true, busy, readOnly, error, onSubmit, children }: {
  title: string;
  testId: string;
  dirty: boolean;
  ready?: boolean;
  busy: boolean;
  readOnly: boolean;
  error: ToolCallError | null;
  onSubmit: () => void;
  children: ReactNode;
}) {
  const { t } = useApp();
  return (
    <form
      className="contents"
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        onSubmit();
      }}
    >
      <SettingsCard
        title={title}
        data-testid={testId}
        footer={
          <Button variant="primary" type="submit" disabled={readOnly || busy || !dirty || !ready} data-testid={`${testId}-save`}>
            {t('money.product.save')}
          </Button>
        }
      >
        <SettingsCardBody>
          {error && !error.body.fields?.length ? <Notice tone="danger" className="sm:col-span-2" title={t('settings.refusedTitle')} description={error.message} /> : null}
          {children}
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

export function InvoiceSettingsCards({ settings, currency }: { settings: Settings; currency: string }) {
  const s = settings.invoicing;
  return (
    <>
      <BusinessCard key={JSON.stringify(s.business)} business={s.business} />
      <SenderCard key={JSON.stringify(s.sender)} sender={s.sender} />
      <DefaultsCard key={JSON.stringify([s.invoices, s.estimates])} invoices={s.invoices} estimates={s.estimates} />
      <PaymentCard key={JSON.stringify([s.partialPayments, s.lateFee, s.tips])} invoicing={s} currency={currency} />
      <ReceiptsCard key={JSON.stringify(s.receipts)} receipts={s.receipts} />
      {s.messages ? <MessagesCard key={JSON.stringify(s.messages)} messages={s.messages} /> : null}
    </>
  );
}

function BusinessCard({ business }: { business: Invoicing['business'] }) {
  const { t } = useApp();
  const card = useCardSave();
  const [v, setV] = useState({ name: blank(business.name), logoUrl: blank(business.logoUrl), address: blank(business.address), phone: blank(business.phone), website: blank(business.website), taxNumber: blank(business.taxNumber) });
  const dirty = v.name !== blank(business.name) || v.logoUrl !== blank(business.logoUrl) || v.address !== blank(business.address) || v.phone !== blank(business.phone) || v.website !== blank(business.website) || v.taxNumber !== blank(business.taxNumber);
  const set = (key: keyof typeof v) => (e: { target: { value: string } }) => setV({ ...v, [key]: e.target.value });
  const input: InvoicingInput = { business: { name: orNull(v.name), logoUrl: orNull(v.logoUrl), address: orNull(v.address), phone: orNull(v.phone), website: orNull(v.website), taxNumber: orNull(v.taxNumber) } };
  return (
    <Card title={t('money.invoiceSettings.business')} testId="invoice-settings-business" dirty={dirty} busy={card.busy} readOnly={card.readOnly} error={card.error} onSubmit={() => void card.save({ invoicing: input })}>
      <SettingsField label={t('money.invoiceSettings.businessName')} htmlFor="is-business-name" hint={t('money.invoiceSettings.businessNameHint')} error={card.field('invoicing.business.name')}>
        <Input id="is-business-name" value={v.name} disabled={card.readOnly} onChange={set('name')} />
      </SettingsField>
      <SettingsField label={t('money.invoiceSettings.logoUrl')} htmlFor="is-logo" error={card.field('invoicing.business.logoUrl')}>
        <PictureInput id="is-logo" value={v.logoUrl} disabled={card.readOnly} onChange={(logoUrl) => setV({ ...v, logoUrl })} testId="invoice-logo" />
      </SettingsField>
      <SettingsField label={t('money.invoiceSettings.address')} htmlFor="is-address" error={card.field('invoicing.business.address')}>
        <Textarea id="is-address" rows={3} value={v.address} disabled={card.readOnly} onChange={set('address')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.phone')} htmlFor="is-phone" error={card.field('invoicing.business.phone')}>
        <Input id="is-phone" type="tel" value={v.phone} disabled={card.readOnly} onChange={set('phone')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.website')} htmlFor="is-website" error={card.field('invoicing.business.website')}>
        <Input id="is-website" value={v.website} disabled={card.readOnly} onChange={set('website')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.taxNumber')} htmlFor="is-tax-number" error={card.field('invoicing.business.taxNumber')}>
        <Input id="is-tax-number" value={v.taxNumber} disabled={card.readOnly} onChange={set('taxNumber')} />
      </SettingsField>
    </Card>
  );
}

function SenderCard({ sender }: { sender: Invoicing['sender'] }) {
  const { t } = useApp();
  const card = useCardSave();
  const [v, setV] = useState({ fromName: blank(sender.fromName), fromEmail: blank(sender.fromEmail), fromNumber: blank(sender.fromNumber) });
  const dirty = v.fromName !== blank(sender.fromName) || v.fromEmail !== blank(sender.fromEmail) || v.fromNumber !== blank(sender.fromNumber);
  const set = (key: keyof typeof v) => (e: { target: { value: string } }) => setV({ ...v, [key]: e.target.value });
  return (
    <Card
      title={t('money.invoiceSettings.sender')}
      testId="invoice-settings-sender"
      dirty={dirty}
      busy={card.busy}
      readOnly={card.readOnly}
      error={card.error}
      onSubmit={() => void card.save({ invoicing: { sender: { fromName: orNull(v.fromName), fromEmail: orNull(v.fromEmail), fromNumber: orNull(v.fromNumber) } } })}
    >
      <SettingsField label={t('money.invoiceSettings.fromName')} htmlFor="is-from-name" error={card.field('invoicing.sender.fromName')}>
        <Input id="is-from-name" value={v.fromName} disabled={card.readOnly} onChange={set('fromName')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.fromEmail')} htmlFor="is-from-email" error={card.field('invoicing.sender.fromEmail')}>
        <Input id="is-from-email" type="email" value={v.fromEmail} disabled={card.readOnly} onChange={set('fromEmail')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.fromNumber')} htmlFor="is-from-number" error={card.field('invoicing.sender.fromNumber')}>
        <Input id="is-from-number" type="tel" value={v.fromNumber} disabled={card.readOnly} onChange={set('fromNumber')} />
      </SettingsField>
    </Card>
  );
}

function DefaultsCard({ invoices, estimates }: { invoices: Invoicing['invoices']; estimates: Invoicing['estimates'] }) {
  const { t } = useApp();
  const card = useCardSave();
  const first = {
    invoiceTitle: blank(invoices.title),
    invoiceTerms: blank(invoices.terms),
    invoicePrefix: invoices.prefix,
    dueDays: String(invoices.dueDays),
    estimateTitle: blank(estimates.title),
    estimateTerms: blank(estimates.terms),
    estimatePrefix: estimates.prefix,
    expiryDays: String(estimates.expiryDays),
  };
  const [v, setV] = useState(first);
  const dirty = (Object.keys(first) as (keyof typeof first)[]).some((k) => v[k] !== first[k]);
  const set = (key: keyof typeof v) => (e: { target: { value: string } }) => setV({ ...v, [key]: e.target.value });
  const dueDays = wholeOrNull(v.dueDays);
  const expiryDays = wholeOrNull(v.expiryDays);
  return (
    <Card
      title={t('money.invoiceSettings.defaults')}
      testId="invoice-settings-defaults"
      dirty={dirty}
      ready={dueDays !== undefined && expiryDays !== undefined}
      busy={card.busy}
      readOnly={card.readOnly}
      error={card.error}
      onSubmit={() =>
        void card.save({
          invoicing: {
            invoices: { title: orNull(v.invoiceTitle), terms: orNull(v.invoiceTerms), prefix: orNull(v.invoicePrefix), dueDays: dueDays ?? null },
            estimates: { title: orNull(v.estimateTitle), terms: orNull(v.estimateTerms), prefix: orNull(v.estimatePrefix), expiryDays: expiryDays ?? null },
          },
        })
      }
    >
      <h4 className="text-body-strong text-text sm:col-span-2">{t('money.invoiceSettings.invoices')}</h4>
      <SettingsField label={t('money.invoiceSettings.title')} htmlFor="is-invoice-title" error={card.field('invoicing.invoices.title')}>
        <Input id="is-invoice-title" value={v.invoiceTitle} placeholder={t('money.invoice.previewTitle')} disabled={card.readOnly} onChange={set('invoiceTitle')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.prefix')} htmlFor="is-invoice-prefix" error={card.field('invoicing.invoices.prefix')}>
        <Input id="is-invoice-prefix" value={v.invoicePrefix} placeholder={t('money.invoice.prefixExample')} disabled={card.readOnly} onChange={set('invoicePrefix')} data-testid="is-invoice-prefix" />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.dueDays')} htmlFor="is-due-days" error={card.field('invoicing.invoices.dueDays') ?? (dueDays === undefined ? t('money.invoiceSettings.wholeDays') : null)}>
        <Input id="is-due-days" inputMode="numeric" value={v.dueDays} disabled={card.readOnly} onChange={set('dueDays')} />
      </SettingsField>
      <SettingsField label={t('money.invoiceSettings.terms')} htmlFor="is-invoice-terms" error={card.field('invoicing.invoices.terms')}>
        <Textarea id="is-invoice-terms" rows={4} value={v.invoiceTerms} disabled={card.readOnly} onChange={set('invoiceTerms')} />
      </SettingsField>
      <h4 className="text-body-strong text-text sm:col-span-2">{t('money.invoiceSettings.estimates')}</h4>
      <SettingsField label={t('money.invoiceSettings.title')} htmlFor="is-estimate-title" error={card.field('invoicing.estimates.title')}>
        <Input id="is-estimate-title" value={v.estimateTitle} placeholder={t('money.estimate.previewTitle')} disabled={card.readOnly} onChange={set('estimateTitle')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.prefix')} htmlFor="is-estimate-prefix" error={card.field('invoicing.estimates.prefix')}>
        <Input id="is-estimate-prefix" value={v.estimatePrefix} placeholder={t('money.invoiceSettings.estimatePrefixExample')} disabled={card.readOnly} onChange={set('estimatePrefix')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.expiryDays')} htmlFor="is-expiry-days" error={card.field('invoicing.estimates.expiryDays') ?? (expiryDays === undefined ? t('money.invoiceSettings.wholeDays') : null)}>
        <Input id="is-expiry-days" inputMode="numeric" value={v.expiryDays} disabled={card.readOnly} onChange={set('expiryDays')} />
      </SettingsField>
      <SettingsField label={t('money.invoiceSettings.terms')} htmlFor="is-estimate-terms" error={card.field('invoicing.estimates.terms')}>
        <Textarea id="is-estimate-terms" rows={4} value={v.estimateTerms} disabled={card.readOnly} onChange={set('estimateTerms')} />
      </SettingsField>
    </Card>
  );
}

function PaymentCard({ invoicing, currency }: { invoicing: Invoicing; currency: string }) {
  const { t } = useApp();
  const card = useCardSave();
  const [allowed, setAllowed] = useState(invoicing.partialPayments.allowed);
  const firstMin = invoicing.partialPayments.minimumBps === null ? '' : percentText(invoicing.partialPayments.minimumBps);
  const [minimum, setMinimum] = useState(firstMin);
  const firstFee = lateFeeDraftOf(invoicing.lateFee);
  const [fee, setFee] = useState<LateFeeDraft | null>(firstFee);
  const firstTips = tipsDraftOf(invoicing.tips);
  const [tips, setTips] = useState<TipsDraft | null>(firstTips);
  const feeCurrency = invoicing.lateFee?.amount?.currency ?? invoicing.lateFee?.max?.currency ?? currency;
  const tipsCurrency = invoicing.tips?.amounts?.[0]?.currency ?? currency;
  const minimumBps = minimum.trim() === '' ? null : bpsOf(minimum);
  const feeIn = lateFeeInput(fee, feeCurrency, false);
  const tipsIn = tipsInput(tips, tipsCurrency);
  const dirty = allowed !== invoicing.partialPayments.allowed || minimum !== firstMin || JSON.stringify(fee) !== JSON.stringify(firstFee) || JSON.stringify(tips) !== JSON.stringify(firstTips);
  const ready = (minimum.trim() === '' || minimumBps !== null) && feeIn !== undefined && tipsIn !== undefined;
  return (
    <Card
      title={t('money.invoiceSettings.payments')}
      testId="invoice-settings-payments"
      dirty={dirty}
      ready={ready}
      busy={card.busy}
      readOnly={card.readOnly}
      error={card.error}
      onSubmit={() =>
        void card.save({
          invoicing: { partialPayments: { allowed, minimumBps: allowed ? minimumBps : null }, tips: tipsIn ?? null },
          lateFee: feeIn ?? null,
        })
      }
    >
      <SettingsToggle htmlFor="is-partial" label={t('money.invoiceSettings.partial')} control={<Switch id="is-partial" checked={allowed} disabled={card.readOnly} onCheckedChange={setAllowed} data-testid="is-partial" />} />
      {allowed ? (
        <SettingsField half label={t('money.invoiceSettings.partialMinimum')} htmlFor="is-partial-min" hint={t('money.invoiceSettings.partialMinimumHint')} error={card.field('invoicing.partialPayments.minimumBps') ?? (minimum.trim() !== '' && minimumBps === null ? t('money.invoiceSettings.percentInvalid') : null)}>
          <Input id="is-partial-min" inputMode="decimal" value={minimum} disabled={card.readOnly} onChange={(e) => setMinimum(e.target.value)} />
        </SettingsField>
      ) : null}
      <SettingsToggle htmlFor="is-late-fee" label={t('money.invoiceSettings.lateFee')} control={<Switch id="is-late-fee" checked={fee !== null} disabled={card.readOnly} onCheckedChange={(on) => setFee(on ? newLateFee() : null)} data-testid="is-late-fee" />} />
      {fee ? (
        <div className="sm:col-span-2">
          <LateFeeField value={fee} onChange={setFee} currency={feeCurrency} disabled={card.readOnly} error={card.field('lateFee')} />
        </div>
      ) : null}
      <SettingsToggle htmlFor="is-tips" label={t('money.invoiceSettings.tips')} control={<Switch id="is-tips" checked={tips !== null} disabled={card.readOnly} onCheckedChange={(on) => setTips(on ? newTips() : null)} data-testid="is-tips" />} />
      {tips ? (
        <div className="sm:col-span-2">
          <TipsField value={tips} onChange={setTips} currency={tipsCurrency} disabled={card.readOnly} error={card.field('invoicing.tips')} />
        </div>
      ) : null}
    </Card>
  );
}

function ReceiptsCard({ receipts }: { receipts: Invoicing['receipts'] }) {
  const { t } = useApp();
  const card = useCardSave();
  const first = { title: blank(receipts.title), prefix: blank(receipts.prefix), startNumber: receipts.startNumber === null ? '' : String(receipts.startNumber), subject: blank(receipts.subject) };
  const [v, setV] = useState(first);
  const dirty = (Object.keys(first) as (keyof typeof first)[]).some((k) => v[k] !== first[k]);
  const set = (key: keyof typeof v) => (e: { target: { value: string } }) => setV({ ...v, [key]: e.target.value });
  const start = wholeOrNull(v.startNumber);
  return (
    <Card
      title={t('money.invoiceSettings.receipts')}
      testId="invoice-settings-receipts"
      dirty={dirty}
      ready={start !== undefined && start !== 0}
      busy={card.busy}
      readOnly={card.readOnly}
      error={card.error}
      onSubmit={() => void card.save({ invoicing: { receipts: { title: orNull(v.title), prefix: orNull(v.prefix), startNumber: start ?? null, subject: orNull(v.subject) } } })}
    >
      <SettingsField label={t('money.invoiceSettings.title')} htmlFor="is-receipt-title" error={card.field('invoicing.receipts.title')}>
        <Input id="is-receipt-title" value={v.title} placeholder={t('money.invoiceSettings.receiptTitle')} disabled={card.readOnly} onChange={set('title')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.prefix')} htmlFor="is-receipt-prefix" error={card.field('invoicing.receipts.prefix')}>
        <Input id="is-receipt-prefix" value={v.prefix} placeholder={t('money.invoiceSettings.receiptPrefixExample')} disabled={card.readOnly} onChange={set('prefix')} />
      </SettingsField>
      <SettingsField half label={t('money.invoiceSettings.startNumber')} htmlFor="is-receipt-start" error={card.field('invoicing.receipts.startNumber') ?? (start === undefined || start === 0 ? t('money.invoiceSettings.wholeNumber') : null)}>
        <Input id="is-receipt-start" inputMode="numeric" value={v.startNumber} placeholder="1" disabled={card.readOnly} onChange={set('startNumber')} />
      </SettingsField>
      <SettingsField label={t('money.invoiceSettings.subject')} htmlFor="is-receipt-subject" error={card.field('invoicing.receipts.subject')}>
        <Input id="is-receipt-subject" value={v.subject} placeholder={t('money.invoiceSettings.subjectPlaceholder')} disabled={card.readOnly} onChange={set('subject')} />
      </SettingsField>
    </Card>
  );
}

const MESSAGES = ['receipt', 'failed', 'cancelled', 'ending', 'over'] as const;

function MessagesCard({ messages }: { messages: Invoicing['messages'] }) {
  const { t } = useApp();
  const card = useCardSave();
  const [v, setV] = useState(messages);
  const changed = MESSAGES.filter((m) => v[m].on !== messages[m].on || blank(v[m].text) !== blank(messages[m].text));
  const input: InvoicingInput = { messages: Object.fromEntries(changed.map((m) => [m, { on: v[m].on, text: orNull(blank(v[m].text)) }])) satisfies InvoicingInput['messages'] };
  return (
    <Card title={t('money.messages.title')} testId="invoice-settings-messages" dirty={changed.length > 0} busy={card.busy} readOnly={card.readOnly} error={card.error} onSubmit={() => void card.save({ invoicing: input })}>
      {MESSAGES.map((m) => (
        <div key={m} className="flex flex-col gap-3 sm:col-span-2">
          <SettingsToggle htmlFor={`is-${m}`} label={t(`money.messages.${m}`)} control={<Switch id={`is-${m}`} checked={v[m].on} disabled={card.readOnly} onCheckedChange={(on) => setV({ ...v, [m]: { ...v[m], on } })} data-testid={`is-${m}`} />} />
          {v[m].on ? (
            <Textarea rows={2} className="field-sizing-content min-h-14" maxLength={2000} aria-label={t('money.messages.own')} value={blank(v[m].text)} placeholder={v[m].ours} disabled={card.readOnly} onChange={(e) => setV({ ...v, [m]: { ...v[m], text: e.target.value } })} data-testid={`is-${m}-text`} />
          ) : null}
        </div>
      ))}
    </Card>
  );
}
