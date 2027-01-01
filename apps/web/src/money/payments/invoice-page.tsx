// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays } from '@mados/shared/local-time';
import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Switch, Textarea, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, Ban, BellRing, CircleSlash, Copy, Download, FileText, HandCoins, LayoutTemplate, Link2, MoreVertical, Pencil, Plus, Save, Send, Settings } from 'lucide-react';
import { Fragment, useEffect, useState, type ReactNode } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import { ContactPicker } from '../../crm/contact-picker.tsx';
import { addMicros, today as todayIn } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { base64ToBlob, ContactName, errorOf, saveBlob, useAct, useLocalDate, useIntent, useMoney } from '../common.tsx';
import { PdfView } from '../pdf-view.tsx';
import { InvoiceHistory, InvoicePayments, REFUND_READS } from './invoice-activity.tsx';
import { ConfirmDialog, Field } from './list-parts.tsx';
import { NoWayToBePaid, useWaysToBePaid } from './no-way-to-be-paid.tsx';
import { useCardLabel, usePaidWords } from './subscription-panel.tsx';
import { CurrencyWait, InvoicePreview, useBusiness, useDocumentCurrency } from './invoice-preview.tsx';
import {
  dayAfter,
  discountDraftOf,
  DiscountField,
  discountInput,
  discountOff,
  lateFeeDraftOf,
  LateFeeField,
  lateFeeInput,
  newLateFee,
  newSchedule,
  newTips,
  partAmounts,
  scheduleDraftOf,
  ScheduleField,
  scheduleInput,
  tipsDraftOf,
  TipsField,
  tipsInput,
  useTaxRows,
  type DiscountDraft,
  type LateFeeDraft,
  type ScheduleDraft,
  type TipsDraft,
} from './invoice-terms.tsx';
import { InvoiceAttachments } from './invoice-files.tsx';
import { BilledCompany, useBilledCompany } from './billed-company.tsx';
import { OpportunityLink } from './opportunity-link.tsx';
import { companyKind } from '../../records/kinds.ts';
import { paidBy, PaidBySelect } from '../../shared/paid-by.tsx';
import { draftOf, draftOfGiven, LinesEditor, linesInput, newLine, NoStateNote, usualRates, useLinePricing, useTaxPreview, type LineDraft } from './lines-editor.tsx';
import { SaveAsTemplateDialog } from '../../shared/templates/save-as-template.tsx';
import { TemplatePickerButton } from '../../shared/templates/template-picker.tsx';
import { PAYMENT_READS, taxIncluded, TONE, USUAL_REMINDER_DAYS, type Invoice, type SendResult } from './types.ts';
import { SendTo, type Address, type SendChannel } from './send-to.tsx';
import { useWholeList } from '../../shared/pages.tsx';

const SHOWN_AT_FIELD = ['dueOn', 'lines', 'name', 'numberPrefix', 'issuedOn', 'discount', 'paymentSchedule', 'lateFee', 'tips', 'parts'] as const;

export function InvoiceScreen() {
  const { subAccountId, invoiceId } = useParams({ strict: false });
  const { contactId } = useSearch({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !invoiceId) return <ModulePage module="payments" />;
  return <InvoiceEditor key={invoiceId} subAccountId={subAccountId} invoiceId={invoiceId === 'new' ? null : invoiceId} forContact={contactId ?? null} />;
}

function FormSection({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-4">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <h2 className="min-w-0 text-title-sm text-text">{title}</h2>
        {aside}
      </div>
      {children}
    </section>
  );
}

function InvoiceEditor({ subAccountId, invoiceId, forContact }: { subAccountId: string; invoiceId: string | null; forContact: string | null }) {
  const { t, prefs } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const navigate = useNavigate();
  const money = useMoney();
  const taxRows = useTaxRows();
  const localDate = useLocalDate();
  const waysToBePaid = useWaysToBePaid();
  const read = useToolQuery('payments.invoices.pdf', invoiceId ? { id: invoiceId } : null);
  const invoice = read.data?.invoice ?? null;
  const business = useBusiness(subAccountId);
  const [templateCurrency, setTemplateCurrency] = useState<string | null>(null);
  const place = useDocumentCurrency(invoice?.currency ?? templateCurrency);
  const defaults = useToolQuery('payments.settings.get', invoiceId === null ? {} : null).data?.invoicing;
  const currency = place.currency ?? '';

  const [contactId, setContactId] = useState<string | null>(invoiceId === null ? forContact : null);
  const [companyId, setCompanyId] = useState<string | null>(null);
  const [opportunityId, setOpportunityId] = useState<string | null>(null);
  const [issuedOn, setIssuedOn] = useState<string>(() => todayIn(prefs.timeZone));
  const [dueOn, setDueOn] = useState<string>(() => addDays(todayIn(prefs.timeZone), 14));
  const [lines, setLines] = useState<LineDraft[]>(() => [newLine()]);
  const [allowPartial, setAllowPartial] = useState(false);
  const [name, setName] = useState('');
  const [prefix, setPrefix] = useState('');
  const [discount, setDiscount] = useState<DiscountDraft | null>(null);
  const [automaticTax, setAutomaticTax] = useState<boolean | null>(null);
  const [schedule, setSchedule] = useState<ScheduleDraft | null>(null);
  const [terms, setTerms] = useState<string | null>(null);
  const [lateFee, setLateFee] = useState<LateFeeDraft | null>(null);
  const [tips, setTips] = useState<TipsDraft | null>(null);
  const [loadedVersion, setLoadedVersion] = useState<string | null>(null);
  const [defaulted, setDefaulted] = useState(false);
  const [changed, setDirty] = useState(false);
  const dirty = invoiceId === null || changed;
  const guard = useLeaveGuard(() => changed);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [sending, setSending] = useState(false);
  const [paying, setPaying] = useState(false);
  const [voiding, setVoiding] = useState(false);
  const [closing, setClosing] = useState(false);
  const [changing, setChanging] = useState(false);
  const [partDays, setPartDays] = useState<Readonly<Record<string, string>>>({});
  const [savingTemplate, setSavingTemplate] = useState(false);
  const [pdfOpen, setPdfOpen] = useState(false);
  const { sumOf } = useLinePricing(currency);
  const billed = useBilledCompany(companyId, invoice?.billedCompany, business.country);
  const lastPart = schedule?.parts.reduce<string>((last, p) => (p.dueOn > last ? p.dueOn : last), '') ?? '';
  const due = schedule && lastPart ? lastPart : dueOn;
  const taxRates = useWholeList('payments.taxes.list', 'taxRates', {}).data?.taxRates ?? [];

  const stamp = invoice
    ? JSON.stringify([invoice.lines.map((l) => [l.id, l.priceId, l.variantId, l.unitAmount.amountMicros, l.quantity, l.taxRateId, l.noTax]), invoice.dueOn, invoice.issuedOn, invoice.allowPartial, invoice.status, invoice.opportunityId, invoice.contactId, invoice.companyId, invoice.name, invoice.number, invoice.discount, invoice.automaticTax, invoice.paymentSchedule?.map((p) => [p.dueOn, p.bps]), invoice.terms, invoice.lateFee, invoice.tips])
    : null;
  useEffect(() => {
    if (!invoice || stamp === loadedVersion) return;
    setLoadedVersion(stamp);
    setContactId(invoice.contactId);
    setCompanyId(invoice.companyId);
    setOpportunityId(invoice.opportunityId);
    setIssuedOn(invoice.issuedOn);
    setDueOn(invoice.dueOn);
    setLines(invoice.lines.length ? invoice.lines.map(draftOf) : [newLine()]);
    setAllowPartial(invoice.allowPartial);
    setName(invoice.name ?? '');
    setPrefix(invoice.number.replace(/\d+$/, ''));
    setDiscount(discountDraftOf(invoice.discount));
    setAutomaticTax(invoice.automaticTax);
    setSchedule(scheduleDraftOf(invoice.paymentSchedule));
    setTerms(invoice.terms);
    setLateFee(lateFeeDraftOf(invoice.lateFee));
    setTips(tipsDraftOf(invoice.tips));
    setChanging(false);
    setPartDays({});
    setDirty(false);
  }, [invoice, stamp, loadedVersion]);

  if (defaults && !defaulted) {
    setDefaulted(true);
    setDueOn(dayAfter(issuedOn, defaults.invoices.dueDays));
    setPrefix(defaults.invoices.prefix);
    setAllowPartial(defaults.partialPayments.allowed);
    setTerms(defaults.invoices.terms);
    setTips(tipsDraftOf(defaults.tips));
  }

  const editable = invoice === null || invoice.status === 'draft';
  const edit = <T,>(set: (v: T) => void) => (v: T) => {
    set(v);
    setDirty(true);
  };
  const preview = useTaxPreview({ contactId: editable ? contactId : null, companyId, lines, currency, kept: invoiceId !== null, discount: discountInput(discount, currency) ?? null, automaticTax });
  const noState = preview?.shopRegion;

  const items = invoice?.lines.filter((l) => l.kind === 'item').map(draftOf) ?? [];
  const before = JSON.stringify([linesInput(items, currency, true), invoice?.discount ? discountInput(discountDraftOf(invoice.discount), currency) : null]);
  const repriced = changing && JSON.stringify([linesInput(lines, currency, true), discountInput(discount, currency)]) !== before;

  const saveSent = async () => {
    if (!invoice) return;
    const off = discountInput(discount, currency);
    if (off === undefined) {
      setError(errorOf(new Error(t('money.terms.unfinished.discount'))));
      return;
    }
    setError(null);
    setBusy(true);
    const saved = await act({
      tool: 'payments.invoices.revise',
      input: {
        id: invoice.id,
        version: invoice.version,
        ...(repriced ? { lines: usualRates(linesInput(lines, currency, true, t('money.lines.item'))), discount: off } : {}),
        ...(invoice.paymentSchedule ? { parts: invoice.paymentSchedule.flatMap((p) => (partDays[p.id] ? [{ id: p.id, dueOn: partDays[p.id] ?? p.dueOn }] : [])) } : dueOn !== invoice.dueOn ? { dueOn } : {}),
        terms: terms?.trim() ? terms.trim() : null,
      },
      done: (data) => t('money.invoice.saved', { number: data.number }),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (saved) setLoadedVersion(null);
  };
  const closeRest = async () => {
    if (!invoice) return;
    await act({ tool: 'payments.invoices.close', input: { id: invoice.id, version: invoice.version }, done: (data) => t('money.invoice.restClosed', { number: data.number }), refresh: PAYMENT_READS, undoable: false });
  };

  const save = async (): Promise<Invoice | null> => {
    setError(null);
    if (!contactId) {
      setError(errorOf(new Error(t('money.invoice.needContact'))));
      return null;
    }
    setBusy(true);
    try {
      const input = linesInput(lines, currency, invoiceId !== null, t('money.lines.item'));
      const asked = { discount: discountInput(discount, currency), tips: tipsInput(tips, currency), paymentSchedule: scheduleInput(schedule, currency), lateFee: lateFeeInput(lateFee, currency, false) };
      const unfinished = (Object.keys(asked) as (keyof typeof asked)[]).find((k) => asked[k] === undefined);
      if (unfinished) {
        setError(errorOf(new Error(t(`money.terms.unfinished.${unfinished}` as MessageKey))));
        return null;
      }
      const extra = {
        ...(name.trim() ? { name: name.trim() } : invoiceId === null ? {} : { name: null }),
        ...(prefix.trim() && prefix !== (invoice?.number.replace(/\d+$/, '') ?? defaults?.invoices.prefix) ? { numberPrefix: prefix.trim() } : {}),
        discount: asked.discount ?? null,
        automaticTax,
        tips: asked.tips ?? null,
        paymentSchedule: asked.paymentSchedule ?? null,
        lateFee: asked.lateFee ?? null,
      };
      if (invoiceId === null) {
        const { data } = await api.change('payments.invoices.create', {
          contactId,
          lines: input,
          issuedOn,
          dueOn: due,
          allowPartial,
          ...(companyId ? { companyId } : {}),
          ...(opportunityId ? { opportunityId } : {}),
          ...(terms?.trim() ? { terms: terms.trim() } : {}),
          ...extra,
        });
        api.cache.invalidate(...PAYMENT_READS);
        toast({ message: t('money.invoice.created', { number: data.number }) });
        void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: data.id }, ignoreBlocker: true });
        return data;
      }
      const saved = await act({
        tool: 'payments.invoices.update',
        input: { id: invoiceId, lines: usualRates(input), contactId, companyId, issuedOn, dueOn: due, allowPartial, opportunityId, terms: terms?.trim() ? terms.trim() : null, ...extra },
        done: (data) => t('money.invoice.saved', { number: data.number }),
        refresh: PAYMENT_READS,
        onError: (caught) => {
          setError(caught);
          return true;
        },
      });
      if (saved) setDirty(false);
      return saved;
    } catch (caught) {
      setError(errorOf(caught));
      return null;
    } finally {
      setBusy(false);
    }
  };

  const startFrom = async (templateId: string) => {
    try {
      const tpl = await api.call('payments.invoice-templates.get', { id: templateId });
      setDefaulted(true);
      setTemplateCurrency(tpl.currency);
      setLines(tpl.lines.length ? tpl.lines.map(draftOfGiven) : [newLine()]);
      setTerms(tpl.terms);
      setDiscount(discountDraftOf(tpl.discount));
      setTips(tipsDraftOf(tpl.tips));
      setLateFee(lateFeeDraftOf(tpl.lateFee));
      if (tpl.allowPartial !== null) setAllowPartial(tpl.allowPartial);
      const due = tpl.dueDays === null ? dueOn : dayAfter(issuedOn, tpl.dueDays);
      setDueOn(due);
      setSchedule(tpl.paymentSchedule ? { kind: 'percent', parts: tpl.paymentSchedule.map((p) => ({ key: crypto.randomUUID(), dueOn: dayAfter(issuedOn, p.afterDays), text: String(p.bps / 100), micros: null })) } : null);
      if (!name.trim()) setName(tpl.name);
      setDirty(true);
      toast({ message: t('money.invoice.fromTemplate', { name: tpl.name }) });
    } catch (caught) {
      setError(errorOf(caught));
    }
  };

  const duplicate = async () => {
    if (!invoice) return;
    const made = await act({ tool: 'payments.invoices.duplicate', input: { id: invoice.id }, done: (data) => t('money.invoice.duplicated', { number: data.number }), refresh: PAYMENT_READS });
    if (made) void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: made.id } });
  };
  const remind = async () => {
    if (!invoice) return;
    await act({
      tool: 'payments.invoices.remind',
      input: { id: invoice.id },
      done: (data) => (data.results.some((r) => r.sent) ? t('money.invoice.reminded', { number: invoice.number }) : t('money.invoice.notReminded', { reason: data.results.find((r) => !r.sent)?.reason ?? '' })),
      refresh: REFUND_READS,
      undoable: false,
    });
  };
  const copyLink = async () => {
    if (!invoice) return;
    let url = invoice.payUrl;
    if (invoice.sentAt === null) {
      if (dirty && !(await save())) return;
      const out = await act({ tool: 'payments.invoices.send', input: { ids: [invoice.id], channels: [] }, done: () => t('money.invoice.markedSent', { number: invoice.number }), refresh: REFUND_READS, undoable: false });
      if (!out) return;
      url = out.invoices[0]?.invoice.payUrl ?? url;
    }
    try {
      await navigator.clipboard.writeText(url);
      toast({ message: t('money.invoice.linkCopied') });
    } catch {
      toast({ message: url });
    }
  };

  const voidIt = async () => {
    if (!invoice) return;
    await act({ tool: 'payments.invoices.void', input: { id: invoice.id }, done: (data) => t('money.invoice.voided', { number: data.number }), refresh: PAYMENT_READS, undoable: false });
  };

  if (invoiceId !== null && read.error && !read.data)
    return (
      <div className="p-6">
        <Notice tone="danger" title={t('money.readError')} description={read.error.message} action={<Button size="sm" onClick={() => void read.refresh()}>{t('records.retry')}</Button>} />
      </div>
    );
  if (invoiceId !== null && !invoice)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-64 w-full" />
      </div>
    );
  if (place.currency === null) return <CurrencyWait error={place.error} retry={place.retry} />;

  const canPay = invoice !== null && invoice.status !== 'void' && invoice.status !== 'draft' && invoice.amountDue.amountMicros > 0;
  const canRecord = invoice !== null && invoice.status !== 'void' && invoice.status !== 'draft' && unpaid(invoice) > 0;
  const canVoid = invoice !== null && invoice.status !== 'void' && invoice.amountPaid.amountMicros === 0;
  const canChange = canPay && invoice.subscriptionId === null;
  const figured = invoice !== null && (changing ? !repriced : !dirty);
  const fees = changing && invoice ? invoice.lines.filter((l) => l.kind !== 'item').map(draftOf) : [];
  const shownLines = [...lines, ...fees];
  const subtotal = sumOf(shownLines);
  const off = figured ? invoice.discountTotal.amountMicros : discountOff(discount, sumOf(lines), currency);
  const tax = figured ? invoice.tax : (preview?.tax ?? null);
  const taxes = figured ? invoice.taxes : (preview?.taxes ?? null);
  const total = figured ? invoice.total.amountMicros : (preview?.total.amountMicros ?? addMicros(subtotal, -off));
  const left = figured ? stillDue(invoice) : changing && invoice ? Math.max(0, addMicros(total, -invoice.amountPaid.amountMicros)) : total;
  const amounts = invoice && (changing || !dirty) && invoice.status !== 'draft' ? { paid: invoice.amountPaid, refunded: invoice.amountRefunded, due: { amountMicros: left, currency } } : null;
  const sentParts = invoice && (changing || !dirty) ? invoice.paymentSchedule?.map((p, i, all) => ({ id: p.id, deposit: p.deposit, dueOn: partDays[p.id] ?? p.dueOn, amount: repriced && i === all.length - 1 ? null : p.amount, status: p.status })) : null;
  const parts = sentParts ?? (schedule ? schedule.parts.map((p, i) => ({ dueOn: p.dueOn, amount: { amountMicros: partAmounts(schedule, total, currency)[i] ?? 0, currency }, status: null })) : null);
  const canSend = invoice !== null && (SENDABLE.has(invoice.status) || (invoice.status === 'paid' && invoice.sentAt === null));

  const itemsSection = (
    <FormSection
      title={t('money.invoice.itemsTitle')}
      aside={
        changing ? null : (
          <div className="flex items-center gap-2">
            <Switch id="invoice-auto-tax" checked={automaticTax === true} onCheckedChange={(v) => edit(setAutomaticTax)(v ? true : null)} data-testid="invoice-auto-tax" />
            <Label htmlFor="invoice-auto-tax">{t('money.invoice.automaticTax')}</Label>
          </div>
        )
      }
    >
      <LinesEditor lines={lines} onChange={edit(setLines)} currency={currency} disabled={false} subtotal={false} billed unsaved={invoiceId === null} taxRates={automaticTax === true || taxRates.length === 0 ? null : taxRates} />
      {error?.fieldMessage('lines') ? <p className="text-small text-danger">{error.fieldMessage('lines')}</p> : null}
      <dl className="ms-auto grid w-full max-w-96 grid-cols-2 gap-y-2 text-body" data-testid="invoice-totals">
        {fees.map((fee) => (
          <Fragment key={fee.key}>
            <dt className="text-text-secondary">{fee.description}</dt>
            <dd className="text-end">
              <Mono className="text-text">{money({ amountMicros: fee.unitMicros ?? 0, currency })}</Mono>
            </dd>
          </Fragment>
        ))}
        <dt className="text-text-secondary">{t('money.lines.subtotal')}</dt>
        <dd className="text-end">
          <Mono className="text-text" data-testid="lines-subtotal">
            {money({ amountMicros: subtotal, currency })}
          </Mono>
        </dd>
        {discount ? (
          <>
            <dt className="text-text-secondary">{t('money.invoice.discount')}</dt>
            <dd className="text-end">
              <Mono className="text-text" data-testid="invoice-discount-amount">
                −{money({ amountMicros: off, currency })}
              </Mono>
            </dd>
            <dd className="col-span-2 flex justify-end">
              <DiscountField value={discount} onChange={edit(setDiscount)} currency={currency} disabled={false} error={error?.fieldMessage('discount') ?? null} />
            </dd>
          </>
        ) : (
          <>
            <dt />
            <dd className="text-end">
              <Button size="sm" variant="ghost" onClick={() => edit(setDiscount)({ kind: 'percent', text: '' })} data-testid="invoice-add-discount">
                <Icon icon={Plus} size="sm" />
                {t('money.invoice.addDiscount')}
              </Button>
            </dd>
          </>
        )}
        {tax && taxes ? (
          taxRows(taxes, taxIncluded(subtotal, off, tax.amountMicros, total)).map((row) => (
            <Fragment key={row.label}>
              <dt className="text-text-secondary">{row.label}</dt>
              <dd className="text-end">
                <Mono className="text-text">{money(row.amount)}</Mono>
              </dd>
            </Fragment>
          ))
        ) : (
          <>
            <dt className="text-text-secondary">{t('money.invoice.tax')}</dt>
            <dd className="text-end text-text-muted">{t('money.invoice.previewTaxLater')}</dd>
          </>
        )}
        {noState ? (
          <dd className="col-span-2 text-end">
            <NoStateNote region={noState} tax={tax && tax.amountMicros} />
          </dd>
        ) : null}
        <dt className="text-text-secondary">{t('money.invoice.total')}</dt>
        <dd className="text-end">
          <Mono className="text-text" data-testid="invoice-total">
            {money({ amountMicros: total, currency })}
          </Mono>
        </dd>
        {changing && invoice ? (
          <>
            <dt className="text-text-secondary">{t('money.invoice.paid')}</dt>
            <dd className="text-end">
              <Mono className="text-text">{money(invoice.amountPaid)}</Mono>
            </dd>
          </>
        ) : null}
        <dt className="border-t border-border pt-2 text-body-strong text-text">{t('money.invoice.due')}</dt>
        <dd className="border-t border-border pt-2 text-end">
          <Mono className="text-body-strong text-text" data-testid="invoice-due-amount">
            {money({ amountMicros: left, currency })}
          </Mono>
        </dd>
      </dl>
      {changing ? null : schedule ? (
        <ScheduleField value={schedule} onChange={edit(setSchedule)} total={total} currency={currency} disabled={false} error={error?.fieldMessage('paymentSchedule') ?? null} money={money} />
      ) : (
        <div className="flex justify-end">
          <Button size="sm" variant="ghost" onClick={() => edit(setSchedule)(newSchedule(dueOn))} data-testid="invoice-add-schedule">
            <Icon icon={Plus} size="sm" />
            {t('money.invoice.addSchedule')}
          </Button>
        </div>
      )}
    </FormSection>
  );

  return (
    <div className="flex min-h-full flex-col bg-surface" data-testid="invoice-editor">
      {guard.question}
      <div className="sticky top-0 z-20 flex min-h-pane-header shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border bg-surface px-4 py-2 md:flex-nowrap md:px-6 md:py-0">
        <Button variant="ghost" asChild>
          <Link to="/s/$subAccountId/payments" params={{ subAccountId }} search={{ type: 'invoices' }} data-testid="invoice-back">
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            {t('money.invoice.back')}
          </Link>
        </Button>
        <div className="flex min-w-0 flex-1 items-center justify-center gap-2">
          <h1 className="truncate text-heading text-text" data-testid="invoice-title">
            {invoice ? (invoice.name ?? t('money.invoice.title', { number: invoice.number })) : name.trim() || t('money.invoice.new')}
          </h1>
          {invoice ? (
            <Badge tone={TONE[invoice.status] ?? 'neutral'} data-testid="invoice-status">
              {t(`money.status.${invoice.status}` as MessageKey)}
            </Badge>
          ) : null}
        </div>
        <div className="flex shrink-0 flex-wrap items-center justify-end gap-2 max-md:basis-full">
          {invoice ? (
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon" variant="ghost" aria-label={t('money.invoice.more')} data-testid="invoice-more">
                  <Icon icon={MoreVertical} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent>
                <MenuItem onSelect={() => setPdfOpen(true)} data-testid="invoice-pdf">
                  <Icon icon={FileText} size="sm" />
                  {t('money.invoice.pdf')}
                </MenuItem>
                {canRecord ? (
                  <MenuItem onSelect={() => setPaying(true)} data-testid="invoice-record-payment">
                    <Icon icon={HandCoins} size="sm" />
                    {t('money.invoice.recordPayment')}
                  </MenuItem>
                ) : null}
                {canSend ? (
                  <MenuItem onSelect={() => void copyLink()} data-testid="invoice-copy-link">
                    <Icon icon={Link2} size="sm" />
                    {invoice.sentAt === null ? t('money.invoice.copyMarkSent') : t('money.invoice.copyLink')}
                  </MenuItem>
                ) : null}
                {canPay && invoice.sentAt ? (
                  <MenuItem onSelect={() => void remind()} data-testid="invoice-remind">
                    <Icon icon={BellRing} size="sm" />
                    {t('money.invoice.remindNow')}
                  </MenuItem>
                ) : null}
                <MenuItem onSelect={() => setSavingTemplate(true)} data-testid="invoice-save-template">
                  <Icon icon={LayoutTemplate} size="sm" />
                  {t('money.invoice.saveTemplate')}
                </MenuItem>
                <MenuItem onSelect={() => void duplicate()} data-testid="invoice-duplicate">
                  <Icon icon={Copy} size="sm" />
                  {t('money.invoice.duplicate')}
                </MenuItem>
                <MenuItem asChild>
                  <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-invoices' }} data-testid="invoice-settings">
                    <Icon icon={Settings} size="sm" />
                    {t('money.invoice.settings')}
                  </Link>
                </MenuItem>
                {canChange && invoice.amountPaid.amountMicros > 0 ? (
                  <>
                    <MenuSeparator />
                    <MenuItem className="text-danger" onSelect={() => setClosing(true)} data-testid="invoice-close-rest">
                      <Icon icon={CircleSlash} size="sm" />
                      {t('money.invoice.closeRest')}
                    </MenuItem>
                  </>
                ) : null}
                {canVoid ? (
                  <>
                    <MenuSeparator />
                    <MenuItem className="text-danger" onSelect={() => setVoiding(true)} data-testid="invoice-void">
                      <Icon icon={Ban} size="sm" />
                      {t('money.invoice.void')}
                    </MenuItem>
                  </>
                ) : null}
              </MenuContent>
            </Menu>
          ) : null}
          {editable && invoiceId !== null ? (
            <Button onClick={() => void save()} disabled={busy || !dirty} data-testid="invoice-save">
              <Icon icon={Save} size="sm" />
              <span className="max-sm:sr-only">{t('money.invoice.save')}</span>
            </Button>
          ) : null}
          {canChange && !changing ? (
            <Button
              onClick={() => {
                setLines(items);
                setChanging(true);
              }}
              data-testid="invoice-change"
            >
              <Icon icon={Pencil} size="sm" />
              {t('money.invoice.change')}
            </Button>
          ) : null}
          {changing ? (
            <>
              <Button
                variant="ghost"
                disabled={busy}
                onClick={() => {
                  setError(null);
                  setLoadedVersion(null);
                }}
                data-testid="invoice-change-cancel"
              >
                {t('records.cancel')}
              </Button>
              <Button variant="primary" disabled={busy || !changed} onClick={() => void saveSent()} data-testid="invoice-change-save">
                <Icon icon={Save} size="sm" />
                {t('money.invoice.saveChanges')}
              </Button>
            </>
          ) : canSend ? (
            <Button
              variant="primary"
              disabled={busy}
              onClick={() => {
                if (dirty) void save().then((saved) => saved && setSending(true));
                else setSending(true);
              }}
              data-testid="invoice-send"
            >
              <Icon icon={Send} size="sm" />
              {invoice?.sentAt ? t('money.invoice.sendAgain') : t('money.invoice.send')}
            </Button>
          ) : null}
          {invoiceId === null ? <TemplatePickerButton type="invoice" sources={['saved']} onChoose={(card) => void startFrom(card.id)} testId="invoice-from-template" /> : null}
          {invoiceId === null ? (
            <Button variant="primary" disabled={busy} onClick={() => void save()} data-testid="invoice-create">
              <Icon icon={Save} size="sm" />
              {t('money.invoice.create')}
            </Button>
          ) : null}
        </div>
      </div>
      <div className="grid flex-1 xl:grid-cols-11">
        <div className="flex min-w-0 flex-col gap-8 px-4 py-6 md:px-6 xl:col-span-6">
          {error?.beyond(...SHOWN_AT_FIELD) ? <Notice tone="danger" title={t('money.invoice.refused')} description={error.beyond(...SHOWN_AT_FIELD)} data-testid="invoice-error" /> : null}
          {waysToBePaid.none && (invoice === null || canSend) ? (
            <NoWayToBePaid />
          ) : null}
          {invoice && changing ? (
            <>
              <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: invoice.contactId }} className="truncate text-heading text-text hover:underline" data-testid="invoice-contact">
                <ContactName id={invoice.contactId} />
              </Link>
              {itemsSection}
              <FormSection title={invoice.paymentSchedule ? t('money.terms.schedule') : t('money.invoice.dueOn')}>
                {sentParts ? (
                  <ol className="flex flex-col gap-2" data-testid="invoice-change-parts">
                    {sentParts.map((p, i) => {
                      const label = p.deposit ? t('money.terms.deposit') : t('money.terms.partN', { n: i + 1 });
                      return (
                        <li key={p.id} className="flex min-h-control items-center gap-3 text-body">
                          <span className="w-16 shrink-0 text-text-secondary">{label}</span>
                          {p.status === 'paid' ? (
                            <span className="min-w-0 flex-1 text-text-muted">
                              {localDate(p.dueOn)}, {t('money.terms.partStatus.paid')}
                            </span>
                          ) : (
                            <span className="min-w-0 flex-1">
                              <Input type="date" className="sm:w-44" aria-label={t('money.terms.partDue', { n: i + 1 })} value={p.dueOn} onChange={(e) => edit(setPartDays)({ ...partDays, [p.id]: e.target.value })} data-testid={`invoice-change-part-${i}`} />
                            </span>
                          )}
                          {p.amount ? <Mono className="text-text">{money(p.amount)}</Mono> : <span className="text-text-muted">{t('money.invoice.theRest')}</span>}
                        </li>
                      );
                    })}
                  </ol>
                ) : (
                  <Input type="date" className="sm:w-44" aria-label={t('money.invoice.dueOn')} value={dueOn} onChange={(e) => edit(setDueOn)(e.target.value)} data-testid="invoice-change-due" />
                )}
                {error?.fieldMessage('dueOn') ?? error?.fieldMessage('parts') ? <p className="text-small text-danger">{error?.fieldMessage('dueOn') ?? error?.fieldMessage('parts')}</p> : null}
              </FormSection>
              <Field label={t('money.invoice.terms')} htmlFor="invoice-change-terms">
                <Textarea id="invoice-change-terms" rows={4} value={terms ?? ''} onChange={(e) => edit(setTerms)(e.target.value)} />
              </Field>
            </>
          ) : invoice && !editable ? (
            <>
              <section className="flex flex-col gap-3" data-testid="invoice-sent">
                <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: invoice.contactId }} className="truncate text-heading text-text hover:underline" data-testid="invoice-contact">
                  <ContactName id={invoice.contactId} />
                </Link>
                {billed[0] ? (
                  <span className="text-body text-text-secondary" data-testid="invoice-company">
                    {billed[0]}
                  </span>
                ) : null}
                <dl className="flex flex-wrap items-end gap-x-8 gap-y-3">
                  <div className="flex w-full flex-col gap-0.5 sm:w-auto">
                    <dt className="text-small text-text-muted">{t('money.invoice.due')}</dt>
                    <dd className="font-mono text-title-xl text-text" data-testid="invoice-due-amount">
                      {money({ amountMicros: stillDue(invoice), currency: invoice.currency })}
                    </dd>
                  </div>
                  {onItsWay(invoice) > 0 ? (
                    <Figure label={t('money.invoice.onItsWay')} testId="invoice-on-its-way">
                      {money({ amountMicros: onItsWay(invoice), currency: invoice.currency })}
                    </Figure>
                  ) : null}
                  <Figure label={t('money.invoice.dueOn')}>{localDate(invoice.dueOn)}</Figure>
                  <Figure label={t('money.invoice.total')}>{money(invoice.total)}</Figure>
                  <Figure label={t('money.invoice.paid')} testId="invoice-paid-amount">
                    {money(invoice.amountPaid)}
                  </Figure>
                  {invoice.amountRefunded.amountMicros > 0 ? (
                    <Figure label={t('money.invoice.refunded')} testId="invoice-refunded-amount">
                      {money(invoice.amountRefunded)}
                    </Figure>
                  ) : null}
                </dl>
              </section>
              <InvoicePayments invoice={invoice} />
              <OpportunityLink key={loadedVersion ?? 'new'} contactId={contactId} value={opportunityId} onChange={edit(setOpportunityId)} saved subAccountId={subAccountId} />
              {lateFee ? (
                <FormSection title={t('money.invoice.lateFees')}>
                  <LateFeeField value={lateFee} onChange={edit(setLateFee)} currency={currency} disabled error={null} />
                </FormSection>
              ) : null}
              <InvoiceAttachments invoice={invoice} disabled={invoice.status === 'void'} />
            </>
          ) : (
            <>
              <FormSection title={t('money.invoice.whoTitle')}>
                <div className="grid gap-6 sm:grid-cols-2">
                  <div className="flex flex-col gap-1.5 sm:row-span-2">
                    <span className="text-body-medium text-text">{t('money.invoice.business')}</span>
                    <div className="flex h-control items-center justify-between gap-2">
                      <span className="truncate text-body text-text" data-testid="invoice-business">
                        {business.name}
                      </span>
                      <Button asChild size="icon-sm" variant="ghost">
                        <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'business-profile' }} aria-label={t('money.invoice.editBusiness')}>
                          <Icon icon={Pencil} size="sm" />
                        </Link>
                      </Button>
                    </div>
                  </div>
                  <Field label={t('money.invoice.contact')} htmlFor="invoice-contact">
                    <ContactPicker
                      id="invoice-contact"
                      label={t('money.invoice.contact')}
                      value={contactId}
                      onChange={(id) => {
                        edit(setContactId)(id);
                        setCompanyId(null);
                        setOpportunityId(null);
                      }}
                      onUndo={(id) => setContactId((current) => current === id ? null : current)}
                    />
                  </Field>
                  <Field label={t(companyKind.words.one)} htmlFor="invoice-company" error={error?.fieldMessage('companyId') ?? null}>
                    <BilledCompany id="invoice-company" contactId={contactId} value={companyId} onChange={edit(setCompanyId)} />
                  </Field>
                </div>
                <OpportunityLink key={loadedVersion ?? 'new'} contactId={contactId} value={opportunityId} onChange={edit(setOpportunityId)} saved={false} subAccountId={subAccountId} />
              </FormSection>
              <FormSection title={t('money.invoice.detailsTitle')}>
                <Field label={t('money.invoice.name')} htmlFor="invoice-name" error={error?.fieldMessage('name') ?? null}>
                  <Input id="invoice-name" maxLength={100} value={name} onChange={(e) => edit(setName)(e.target.value)} data-testid="invoice-name" />
                </Field>
                <div className="grid gap-4 sm:grid-cols-3">
                  <Field label={t('money.invoice.number')} htmlFor="invoice-prefix" error={error?.fieldMessage('numberPrefix') ?? null}>
                    <div className="flex min-w-0">
                      <Input id="invoice-prefix" className="w-20 rounded-e-none" aria-label={t('money.invoice.prefix')} value={prefix} placeholder={t('money.invoice.prefixExample')} onChange={(e) => edit(setPrefix)(e.target.value)} data-testid="invoice-prefix" />
                      <Input id="invoice-number" className="min-w-0 flex-1 rounded-s-none border-s-0" readOnly value={invoice?.number.slice(invoice.number.replace(/\d+$/, '').length) ?? ''} placeholder={t('money.invoice.numberNext')} aria-label={t('money.invoice.number')} />
                    </div>
                  </Field>
                  <Field label={t('money.invoice.issuedOn')} htmlFor="invoice-issued" error={error?.fieldMessage('issuedOn') ?? null}>
                    <Input id="invoice-issued" type="date" value={issuedOn} onChange={(e) => edit(setIssuedOn)(e.target.value)} />
                  </Field>
                  <Field label={t('money.invoice.dueOn')} htmlFor="invoice-due" error={error?.fieldMessage('dueOn') ?? null}>
                    <Input id="invoice-due" type="date" value={due} disabled={schedule !== null} {...(schedule ? { title: t('money.invoice.dueFromSchedule') } : {})} onChange={(e) => edit(setDueOn)(e.target.value)} />
                  </Field>
                </div>
                <div className="flex items-center gap-2">
                  <Checkbox id="invoice-partial" checked={allowPartial} onCheckedChange={(v) => edit(setAllowPartial)(v === true)} />
                  <Label htmlFor="invoice-partial">{t('money.invoice.allowPartial')}</Label>
                </div>
              </FormSection>
              {itemsSection}
              <FormSection title={t('money.invoice.optionsTitle')}>
                <div className="flex flex-col gap-4">
                  <Option id="invoice-terms" label={t('money.invoice.terms')} checked={terms !== null} disabled={false} onChange={(on) => edit(setTerms)(on ? '' : null)}>
                    {terms !== null ? (
                      <Textarea id="invoice-terms-text" aria-label={t('money.invoice.terms')} rows={4} value={terms} onChange={(e) => edit(setTerms)(e.target.value)} className="ms-7 w-auto" data-testid="invoice-terms-text" />
                    ) : null}
                  </Option>
                  <Option id="invoice-late-fees" label={t('money.invoice.lateFees')} hint={lateFee ? null : t('money.invoice.lateFeesHint')} checked={lateFee !== null} disabled={false} onChange={(on) => edit(setLateFee)(on ? newLateFee() : null)}>
                    {lateFee ? <LateFeeField value={lateFee} onChange={edit(setLateFee)} currency={currency} disabled={false} error={error?.fieldMessage('lateFee') ?? null} /> : null}
                  </Option>
                  <Option id="invoice-tips" label={t('money.invoice.tips')} checked={tips !== null} disabled={false} onChange={(on) => edit(setTips)(on ? newTips() : null)}>
                    {tips ? <TipsField value={tips} onChange={edit(setTips)} currency={currency} disabled={false} error={error?.fieldMessage('tips') ?? null} /> : null}
                  </Option>
                  <InvoiceAttachments invoice={invoice} disabled={false} />
                </div>
              </FormSection>
            </>
          )}
          {invoice ? <InvoiceHistory invoiceId={invoice.id} /> : null}
        </div>
        <div className="min-w-0 border-t border-border bg-surface-subtle px-4 py-6 md:px-6 xl:col-span-5 xl:border-s xl:border-t-0">
          <div className="xl:sticky xl:top-20">
            <InvoicePreview subAccountId={subAccountId} number={invoice?.number ?? null} contactId={contactId} company={billed} issuedOn={issuedOn} dueOn={sentParts?.at(-1)?.dueOn ?? due} lines={shownLines} currency={currency} tax={tax} taxes={taxes} amounts={amounts} name={name.trim() || null} discount={off > 0 ? { amountMicros: off, currency } : null} total={{ amountMicros: total, currency }} parts={parts} terms={terms?.trim() || null} tips={tips !== null} />
          </div>
        </div>
      </div>
      {invoice && sending ? <SendDialog invoice={invoice} onClose={() => setSending(false)} /> : null}
      {invoice && paying ? <PaymentDialog invoice={invoice} usual={waysToBePaid.byHand} onClose={() => setPaying(false)} /> : null}
      {invoice && savingTemplate ? (
        <SaveAsTemplateDialog
          open
          onClose={() => setSavingTemplate(false)}
          defaultName={invoice.name ?? invoice.number}
          tool="payments.invoice-templates.save"
          input={(templateName) => ({ name: templateName, invoiceId: invoice.id })}
          testPrefix="invoice-template"
        />
      ) : null}
      {invoice ? (
        <ConfirmDialog
          open={voiding}
          title={t('money.invoice.voidTitle', { number: invoice.number })}
          description={t('money.invoice.voidDescription')}
          confirm={t('money.invoice.void')}
          keep={t('money.invoice.voidKeep')}
          busy={busy}
          onConfirm={() => {
            setVoiding(false);
            void voidIt();
          }}
          onClose={() => setVoiding(false)}
          testId="invoice-void-dialog"
        />
      ) : null}
      {invoice ? (
        <ConfirmDialog
          open={closing}
          title={t('money.invoice.closeRestTitle', { number: invoice.number })}
          description={t('money.invoice.closeRestDescription', { amount: money(invoice.amountDue) })}
          confirm={t('money.invoice.closeRest')}
          keep={t('money.invoice.voidKeep')}
          busy={busy}
          onConfirm={() => {
            setClosing(false);
            void closeRest();
          }}
          onClose={() => setClosing(false)}
          testId="invoice-close-dialog"
        />
      ) : null}
      {invoice ? (
        <Sheet open={pdfOpen} onOpenChange={setPdfOpen}>
          <SheetContent title={t('money.invoice.pdfTitle', { number: invoice.number })} closeLabel={t('shell.close')} className="w-full sm:max-w-2xl" data-testid="invoice-pdf-panel">
            <div className="flex flex-col gap-3 overflow-y-auto">
              <div className="flex justify-end">
                <Button size="sm" disabled={!read.data} onClick={() => read.data && saveBlob(base64ToBlob(read.data.pdfBase64, 'application/pdf'), `${invoice.number}.pdf`)} data-testid="invoice-pdf-download">
                  <Icon icon={Download} size="sm" />
                  {t('money.invoice.download')}
                </Button>
              </div>
              {pdfOpen && read.data ? <PdfView base64={read.data.pdfBase64} label={invoice.number} /> : null}
            </div>
          </SheetContent>
        </Sheet>
      ) : null}
    </div>
  );
}

function Figure({ label, testId, children }: { label: string; testId?: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-0.5">
      <dt className="text-small text-text-muted">{label}</dt>
      <dd className="text-body text-text" data-testid={testId}>
        {children}
      </dd>
    </div>
  );
}

function Option({ id, label, hint, checked, disabled, onChange, children }: { id: string; label: string; hint?: string | null; checked: boolean; disabled: boolean; onChange: (on: boolean) => void; children?: ReactNode }) {
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-start gap-2">
        <Checkbox id={id} className="mt-0.5" checked={checked} disabled={disabled} onCheckedChange={(v) => onChange(v === true)} data-testid={id} />
        <div className="flex flex-col">
          <Label htmlFor={id}>{label}</Label>
          {hint ? <span className="text-small text-text-muted">{hint}</span> : null}
        </div>
      </div>
      {children}
    </div>
  );
}

const SENDABLE: ReadonlySet<Invoice['status']> = new Set(['draft', 'sent', 'overdue', 'partly-paid']);

const daysFrom = (from: string, to: string): number => Math.round((Date.parse(to) - Date.parse(from)) / 86_400_000);

function LateDue({ invoice, today, keep, onKeep }: { invoice: Invoice; today: string; keep: boolean; onKeep: (keep: boolean) => void }) {
  const { t } = useApp();
  const localDate = useLocalDate();
  const was = invoice.nextDueOn;
  const later = daysFrom(invoice.issuedOn, today);
  const days = daysFrom(invoice.issuedOn, was);
  const date = localDate(was);
  return (
    <div className="flex flex-col gap-1.5" data-testid="send-late">
      <Label htmlFor="send-due">{t('money.invoice.dueOn')}</Label>
      <Select value={keep ? 'keep' : 'new'} onValueChange={(v) => onKeep(v === 'keep')}>
        <SelectTrigger id="send-due" data-testid="send-due">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="new">{localDate(dayAfter(was, later))}</SelectItem>
          <SelectItem value="keep">{t('money.invoice.keepDue', { date })}</SelectItem>
        </SelectContent>
      </Select>
      <p className="text-small text-text-muted">
        {keep
          ? t(days === 0 ? 'money.invoice.keepDueTodayHint' : 'money.invoice.keepDueHint', { count: days })
          : invoice.paymentSchedule
            ? t('money.invoice.newPartsHint', { date, count: later })
            : t(days === 0 ? 'money.invoice.newDueTodayHint' : 'money.invoice.newDueHint', { date, count: days })}
      </p>
    </div>
  );
}

function SendDialog({ invoice, onClose }: { invoice: Invoice; onClose: () => void }) {
  const { t, format, prefs } = useApp();
  const today = todayIn(prefs.timeZone);
  const late = invoice.status === 'draft' && invoice.nextDueOn < today;
  const [keep, setKeep] = useState(false);
  const act = useAct();
  const contact = useToolQuery('contacts.get', { id: invoice.contactId });
  const known = contact.data !== undefined;
  const addressesOf = (channel: SendChannel): readonly Address[] | undefined => (channel === 'email' ? contact.data?.emails : contact.data?.phones);
  const byEmail = addressesOf('email')?.length !== 0;
  const byText = addressesOf('sms')?.length !== 0;
  const [email, setEmail] = useState(true);
  const [sms, setSms] = useState(false);
  useEffect(() => {
    if (!known) return;
    setEmail(byEmail);
    setSms(!byEmail && byText);
  }, [known, byEmail, byText]);
  const [picked, setPicked] = useState<Readonly<Partial<Record<SendChannel, string>>>>({});
  const [results, setResults] = useState<SendResult[] | null>(null);
  const [busy, setBusy] = useState(false);
  const { may, probe } = useMay(['payments.settings.update'], { failedIsNone: true });
  const planned = useToolQuery('payments.settings.get', {}).data?.reminderDays;
  const [reminding, setReminding] = useState(false);
  const days = format.list((planned?.length ? planned : USUAL_REMINDER_DAYS).map((n) => format.number(n)));
  const send = async () => {
    setBusy(true);
    if (reminding && planned?.length === 0 && !(await act({ tool: 'payments.settings.update', input: { reminderDays: USUAL_REMINDER_DAYS }, done: () => t('money.reminders.saved'), refresh: PAYMENT_READS }))) {
      setBusy(false);
      return;
    }
    const channels: ToolInput<'payments.invoices.send'>['channels'] = [];
    if (email) channels.push('email');
    if (sms) channels.push('sms');
    const toEmail = email ? picked.email : undefined;
    const toPhone = sms ? picked.sms : undefined;
    const to = toEmail || toPhone ? [{ contactId: invoice.contactId, ...(toEmail ? { email: toEmail } : {}), ...(toPhone ? { phone: toPhone } : {}) }] : [];
    const out = await act({
      tool: 'payments.invoices.send',
      input: { ids: [invoice.id], channels, ...(to.length > 0 ? { to } : {}), ...(late && keep ? { keepDates: true } : {}) },
      done: (data) => (data.invoices[0]?.results.some((r) => r.sent) ? t('money.invoice.sent', { number: invoice.number }) : t('money.invoice.notSentToast', { number: invoice.number })),
      refresh: PAYMENT_READS,
      undoable: false,
    });
    setBusy(false);
    const got = out?.invoices[0]?.results ?? null;
    if (got && got.every((r) => r.sent)) onClose();
    else setResults(got);
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.invoice.sendTitle', { number: invoice.number })} closeLabel={t('shell.close')} data-testid="send-dialog">
        <div className="flex flex-col gap-3">
          {(['email', 'sms'] as const).map((channel) => (
            <div key={channel} className="flex items-start gap-2">
              <Checkbox
                id={`send-${channel}`}
                className="mt-0.5"
                checked={channel === 'email' ? email : sms}
                disabled={known && !(channel === 'email' ? byEmail : byText)}
                onCheckedChange={(v) => (channel === 'email' ? setEmail(v === true) : setSms(v === true))}
              />
              <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                <Label htmlFor={`send-${channel}`}>{t(channel === 'email' ? 'money.invoice.sendByEmail' : 'money.invoice.sendByText')}</Label>
                {known ? (
                  <SendTo
                    contactId={invoice.contactId}
                    channel={channel}
                    name={null}
                    addresses={addressesOf(channel)}
                    value={picked[channel] ?? null}
                    onPick={(value) => setPicked((now) => ({ ...now, [channel]: value }))}
                  />
                ) : null}
              </div>
            </div>
          ))}
          {late ? <LateDue invoice={invoice} today={today} keep={keep} onKeep={setKeep} /> : null}
          {planned?.length === 0 && mayShow(may, 'payments.settings.update') ? (
            <div className="flex items-start gap-2 border-t border-border pt-3">
              <Checkbox id="send-reminders" className="mt-0.5" checked={reminding} onCheckedChange={(v) => setReminding(v === true)} data-testid="send-reminders" />
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <Label htmlFor="send-reminders">{t('money.reminders.offer', { days })}</Label>
                {reminding ? <p className="text-small text-text-muted">{t('money.reminders.pastDays')}</p> : null}
              </div>
            </div>
          ) : planned?.length ? (
            <p className="text-small text-text-muted" data-testid="send-reminders-on">
              {planned.every((n) => n > 0) ? t('money.reminders.planned', { days }) : t('money.reminders.plannedAround')}
            </p>
          ) : null}
          {probe}
          {results
            ? results
                .filter((r) => !r.sent)
                .map((r) => <Notice key={r.channel} tone="warning" title={t('money.invoice.channelNotSent', { channel: t(`money.channel.${r.channel}`) })} description={r.reason ?? ''} />)
            : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || (!email && !sms)} onClick={() => void send()} data-testid="send-submit">
              <Icon icon={Send} size="sm" />
              {t('money.invoice.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function unpaid(invoice: Invoice): number {
  return addMicros(invoice.total.amountMicros, -invoice.amountPaid.amountMicros);
}

function onItsWay(invoice: Invoice): number {
  return invoice.status === 'void' ? 0 : addMicros(unpaid(invoice), -invoice.amountDue.amountMicros);
}

function stillDue(invoice: Invoice): number {
  return addMicros(invoice.amountDue.amountMicros, onItsWay(invoice));
}

function dueNow(invoice: Invoice): number {
  if (invoice.amountDue.amountMicros === 0) return unpaid(invoice);
  const open = (invoice.paymentSchedule ?? []).filter((p) => p.status !== 'paid');
  const come = open.filter((p) => p.status !== 'upcoming');
  const now = (come.length > 0 ? come : open.slice(0, 1)).reduce((sum, p) => sum + p.amount.amountMicros - p.paid.amountMicros, 0);
  return now > 0 ? Math.min(now, invoice.amountDue.amountMicros) : invoice.amountDue.amountMicros;
}

const CARD_TOOLS = ['payments.invoices.pay', 'payments.cards.list'] as const;

function PaymentDialog({ invoice, usual, onClose }: { invoice: Invoice; usual: string | undefined; onClose: () => void }) {
  const { t, prefs } = useApp();
  const act = useAct();
  const intent = useIntent();
  const money = useMoney();
  const cardLabel = useCardLabel();
  const paidWords = usePaidWords();
  const { may, probe } = useMay(CARD_TOOLS, { failedIsNone: true });
  const cards = useToolQuery('payments.cards.list', may?.size === 2 ? { contactId: invoice.contactId } : null);
  const saved = (cards.data?.cards ?? []).filter((c) => invoice.amountDue.amountMicros > 0 && c.removedAt === null && c.paymentAccountId === invoice.paymentAccountId);
  const [amount, setAmount] = useState<number | null>(dueNow(invoice));
  const [method, setMethod] = useState<string>(usual ?? 'bank-transfer');
  const card = saved.find((c) => c.id === method);
  const most = card ? invoice.amountDue : { amountMicros: unpaid(invoice), currency: invoice.currency };
  const tooMuch = amount !== null && amount > most.amountMicros;
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState('');
  const today = todayIn(prefs.timeZone);
  const [paidOn, setPaidOn] = useState<string>(today);
  const [error, setError] = useState<ToolCallError | null>(null);
  const onError = (caught: ToolCallError) => {
    setError(caught);
    return true;
  };
  const pay = async () => {
    if (amount === null) return;
    const paid = { amountMicros: amount, currency: invoice.currency };
    setBusy(true);
    setError(null);
    const done = card
      ? await act({ tool: 'payments.invoices.pay', input: { id: invoice.id, amount: paid, paymentMethodId: card.id }, intent, done: (p) => paidWords(p.payment, t('money.contactPay.charged', { amount: money(paid) })), refresh: REFUND_READS, undoable: false, onError })
      : await act({
          tool: 'payments.invoices.record-payment',
          input: { id: invoice.id, amount: paid, ...paidBy(method), ...(paidOn && paidOn !== today ? { paidOn } : {}), ...(note.trim() ? { note: note.trim() } : {}) },
          done: () => t('money.invoice.paymentRecorded', { number: invoice.number }),
          refresh: REFUND_READS,
          undoable: false,
          onError,
        });
    setBusy(false);
    if (done) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.invoice.recordPayment')} closeLabel={t('shell.close')} data-testid="payment-dialog">
        {probe}
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t(card ? 'money.contactPay.notCharged' : 'money.invoice.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.invoice.amount')} htmlFor="payment-amount" error={tooMuch ? t('money.invoice.paymentTooMuch', { amount: money(most) }) : (error?.fieldMessage('amount') ?? null)}>
            <MoneyInput id="payment-amount" value={amount} onChange={setAmount} currency={invoice.currency} />
          </FieldRow>
          <FieldRow label={t('money.invoice.method')} htmlFor="payment-method">
            <PaidBySelect id="payment-method" value={method} onChange={setMethod} more={saved.map((c) => ({ value: c.id, label: cardLabel(c) }))} />
          </FieldRow>
          {card ? null : (
            <>
              <FieldRow label={t('money.invoice.paidOn')} htmlFor="payment-paid-on" error={error?.fieldMessage('paidOn') ?? null}>
                <Input id="payment-paid-on" type="date" value={paidOn} max={today} onChange={(e) => setPaidOn(e.target.value)} data-testid="payment-paid-on" />
              </FieldRow>
              <FieldRow label={t('money.invoice.note')} htmlFor="payment-note">
                <Input id="payment-note" value={note} onChange={(e) => setNote(e.target.value)} />
              </FieldRow>
            </>
          )}
          {!card && !tooMuch && amount !== null && amount > invoice.amountDue.amountMicros ? (
            <p className="text-body text-text-secondary" data-testid="payment-calls-off">
              {t('money.invoice.callsOff')}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || amount === null || amount <= 0 || tooMuch} onClick={() => void pay()} data-testid="payment-submit">
              {t(card ? 'money.contactPay.chargeNow' : 'money.invoice.recordPayment')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
