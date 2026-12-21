// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Switch, Textarea, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, Ban, BellRing, Copy, Download, FileText, HandCoins, LayoutTemplate, Link2, MoreVertical, Pencil, Plus, Save, Send, Settings } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { AddRecordDialog } from '../../crm/add-record.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { contactKind } from '../../records/kinds.ts';
import { useMay, mayShow } from '../../shared/may.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { base64ToBlob, ContactName, errorOf, saveBlob, todayIn, useAct, useMoney } from '../common.tsx';
import { PdfView } from '../pdf-view.tsx';
import { InvoiceHistory, InvoicePayments, REFUND_READS } from './invoice-activity.tsx';
import { ConfirmDialog } from './list-parts.tsx';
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
  type DiscountDraft,
  type LateFeeDraft,
  type ScheduleDraft,
  type TipsDraft,
} from './invoice-terms.tsx';
import { InvoiceAttachments } from './invoice-files.tsx';
import { draftOf, draftOfGiven, LinesEditor, linesInput, newLine, useLinePricing, type LineDraft } from './lines-editor.tsx';
import { SaveAsTemplateDialog } from '../../shared/templates/save-as-template.tsx';
import { TemplatePickerButton } from '../../shared/templates/template-picker.tsx';
import { PAYMENT_READS, TONE, type Invoice, type SendResult } from './types.ts';
import { SendTo, type Address, type SendChannel } from './send-to.tsx';

const SHOWN_AT_FIELD = ['dueOn', 'lines', 'name', 'numberPrefix', 'issuedOn', 'discount', 'paymentSchedule', 'lateFee', 'tips'] as const;

export function InvoiceScreen() {
  const { subAccountId, invoiceId } = useParams({ strict: false });
  const { contactId } = useSearch({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !invoiceId) return <ModulePage module="payments" />;
  return <InvoiceEditor key={invoiceId} subAccountId={subAccountId} invoiceId={invoiceId === 'new' ? null : invoiceId} forContact={contactId ?? null} />;
}

function Field({ label, htmlFor, error, children }: { label: string; htmlFor: string; error?: string | null; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <label htmlFor={htmlFor} className="text-body-medium text-text">
        {label}
      </label>
      {children}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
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

function InvoiceContact({ subAccountId, value, onChange, onUndo }: { subAccountId: string; value: string | null; onChange: (id: string | null) => void; onUndo: (id: string) => void }) {
  const { t } = useApp();
  const { may, probe } = useMay(['contacts.create'], { failedIsNone: true });
  const [adding, setAdding] = useState(false);
  const [picked, setPicked] = useState<{ id: string; label: string }>();
  const canCreate = mayShow(may, 'contacts.create');
  return (
    <>
      {probe}
      <RecordPicker
        id="invoice-contact"
        kind={contactKind}
        value={value}
        {...(picked?.id === value ? { valueLabel: picked.label } : {})}
        onChange={(id) => {
          setPicked(undefined);
          onChange(id);
        }}
        label={t('money.invoice.contact')}
        footer={canCreate ? (
          <Button type="button" variant="ghost" className="justify-start border-t border-border" onClick={() => setAdding(true)} data-testid="invoice-new-contact">
            <Icon icon={Plus} size="sm" />
            {t('crm.add.button', { record: t(contactKind.words.one) })}
          </Button>
        ) : null}
      />
      {canCreate && adding ? (
        <AddRecordDialog
          kind={contactKind}
          subAccountId={subAccountId}
          open
          onClose={() => setAdding(false)}
          onPick={(row) => {
            setPicked({ id: row.id, label: contactKind.name(row) || t('records.unnamed') });
            onChange(row.id);
          }}
          onUndo={onUndo}
        />
      ) : null}
    </>
  );
}

function InvoiceEditor({ subAccountId, invoiceId, forContact }: { subAccountId: string; invoiceId: string | null; forContact: string | null }) {
  const { t, prefs } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const navigate = useNavigate();
  const money = useMoney();
  const paymentAccounts = useToolQuery('payments.accounts.list', {});
  const manualMethods = useToolQuery('payments.manual-methods.get', {});
  const noPaymentAccount =
    paymentAccounts.data !== undefined && !paymentAccounts.data.accounts.some((a) => a.status === 'ready') && manualMethods.data !== undefined && !manualMethods.data.methods.some((m) => m.on);
  const read = useToolQuery('payments.invoices.pdf', invoiceId ? { id: invoiceId } : null);
  const invoice = read.data?.invoice ?? null;
  const business = useBusiness(subAccountId);
  const [templateCurrency, setTemplateCurrency] = useState<string | null>(null);
  const place = useDocumentCurrency(invoice?.currency ?? templateCurrency);
  const currency = place.currency ?? '';

  const [contactId, setContactId] = useState<string | null>(invoiceId === null ? forContact : null);
  const [opportunityId, setOpportunityId] = useState<string | null>(null);
  const [issuedOn, setIssuedOn] = useState(() => todayIn(prefs.timeZone));
  const [dueOn, setDueOn] = useState(() => todayIn(prefs.timeZone, 14));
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
  const [dirty, setDirty] = useState(invoiceId === null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [sending, setSending] = useState(false);
  const [paying, setPaying] = useState(false);
  const [voiding, setVoiding] = useState(false);
  const [savingTemplate, setSavingTemplate] = useState(false);
  const [pdfOpen, setPdfOpen] = useState(false);
  const { sumOf } = useLinePricing(currency);
  const lastPart = schedule?.parts.reduce<string>((last, p) => (p.dueOn > last ? p.dueOn : last), '') ?? '';
  const due = schedule && lastPart ? lastPart : dueOn;
  const taxRates = useToolQuery('payments.taxes.list', {}).data?.taxRates ?? [];

  const stamp = invoice
    ? JSON.stringify([invoice.lines.map((l) => l.id), invoice.dueOn, invoice.issuedOn, invoice.allowPartial, invoice.status, invoice.opportunityId, invoice.contactId, invoice.name, invoice.number, invoice.discount, invoice.automaticTax, invoice.paymentSchedule?.map((p) => [p.dueOn, p.bps]), invoice.terms, invoice.lateFee, invoice.tips])
    : null;
  useEffect(() => {
    if (!invoice || stamp === loadedVersion) return;
    setLoadedVersion(stamp);
    setContactId(invoice.contactId);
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
    setDirty(false);
  }, [invoice, stamp, loadedVersion]);

  const editable = invoice === null || invoice.status === 'draft';
  const edit = <T,>(set: (v: T) => void) => (v: T) => {
    set(v);
    setDirty(true);
  };

  const save = async (): Promise<Invoice | null> => {
    setError(null);
    if (!contactId) {
      setError(errorOf(new Error(t('money.invoice.needContact'))));
      return null;
    }
    setBusy(true);
    try {
      const input = linesInput(lines, currency);
      const asked = { discount: discountInput(discount, currency), tips: tipsInput(tips, currency), paymentSchedule: scheduleInput(schedule, currency), lateFee: lateFeeInput(lateFee, currency, false) };
      const unfinished = (Object.keys(asked) as (keyof typeof asked)[]).find((k) => asked[k] === undefined);
      if (unfinished) {
        setError(errorOf(new Error(t(`money.terms.unfinished.${unfinished}` as MessageKey))));
        return null;
      }
      const extra = {
        ...(name.trim() ? { name: name.trim() } : invoiceId === null ? {} : { name: null }),
        ...(prefix.trim() && prefix !== invoice?.number.replace(/\d+$/, '') ? { numberPrefix: prefix.trim() } : {}),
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
          ...(opportunityId ? { opportunityId } : {}),
          ...(terms?.trim() ? { terms: terms.trim() } : {}),
          ...extra,
        });
        api.cache.invalidate(...PAYMENT_READS);
        toast({ message: t('money.invoice.created', { number: data.number }) });
        void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: data.id } });
        return data;
      }
      const saved = await act({
        tool: 'payments.invoices.update',
        input: { id: invoiceId, lines: input, contactId, issuedOn, dueOn: due, allowPartial, opportunityId, terms: terms?.trim() ? terms.trim() : null, ...extra },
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
      input: { id: invoice.id, channels: ['email'] },
      done: (data) => (data.results.some((r) => r.sent) ? t('money.invoice.reminded', { number: invoice.number }) : t('money.invoice.notReminded', { reason: data.results.find((r) => !r.sent)?.reason ?? '' })),
      refresh: REFUND_READS,
      undoable: false,
    });
  };
  const copyLink = async () => {
    if (!invoice) return;
    let url = invoice.payUrl;
    if (invoice.status === 'draft') {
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
  const canVoid = invoice !== null && invoice.status !== 'void' && invoice.amountPaid.amountMicros === 0;
  const subtotal = invoice && !dirty ? invoice.subtotal.amountMicros : sumOf(lines);
  const off = invoice && !dirty ? invoice.discountTotal.amountMicros : discountOff(discount, subtotal, currency);
  const tax = invoice && !dirty ? invoice.tax : null;
  const amounts = invoice && !dirty && invoice.status !== 'draft' ? { paid: invoice.amountPaid, refunded: invoice.amountRefunded, due: invoice.amountDue } : null;
  const total = invoice && !dirty ? invoice.total.amountMicros : addMicros(subtotal, -off, tax?.amountMicros ?? 0);
  const parts = invoice && !dirty && invoice.paymentSchedule ? invoice.paymentSchedule.map((p) => ({ dueOn: p.dueOn, amount: p.amount, status: p.status })) : schedule ? schedule.parts.map((p, i) => ({ dueOn: p.dueOn, amount: { amountMicros: partAmounts(schedule, total, currency)[i] ?? 0, currency }, status: null })) : null;
  const canSend = invoice !== null && SENDABLE.has(invoice.status);

  return (
    <div className="flex min-h-full flex-col bg-surface" data-testid="invoice-editor">
      <div className="sticky top-0 z-20 flex h-pane-header shrink-0 items-center gap-3 border-b border-border bg-surface px-4 md:px-6">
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
        <div className="flex shrink-0 items-center gap-2">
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
                {canPay ? (
                  <MenuItem onSelect={() => setPaying(true)} data-testid="invoice-record-payment">
                    <Icon icon={HandCoins} size="sm" />
                    {t('money.invoice.recordPayment')}
                  </MenuItem>
                ) : null}
                {canSend ? (
                  <MenuItem onSelect={() => void copyLink()} data-testid="invoice-copy-link">
                    <Icon icon={Link2} size="sm" />
                    {invoice.status === 'draft' ? t('money.invoice.copyMarkSent') : t('money.invoice.copyLink')}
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
              {t('money.invoice.save')}
            </Button>
          ) : null}
          {canSend ? (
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
          {noPaymentAccount && (invoice === null || canSend) ? (
            <Notice
              tone="info"
              title={t('money.invoice.noAccountTitle')}
              data-testid="invoice-no-account"
              action={
                <span className="flex flex-wrap gap-2">
                  <Button asChild size="sm">
                    <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-accounts' }}>
                      {t('money.invoice.connectAccount')}
                    </Link>
                  </Button>
                  <Button asChild size="sm" variant="ghost">
                    <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-manual-methods' }} data-testid="invoice-manual-methods">
                      {t('money.invoice.manualMethods')}
                    </Link>
                  </Button>
                </span>
              }
            />
          ) : null}
          <FormSection title={t('money.invoice.whoTitle')}>
            <div className="grid gap-6 sm:grid-cols-2">
              <div className="flex flex-col gap-1.5">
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
                {editable ? (
                  <InvoiceContact
                    subAccountId={subAccountId}
                    value={contactId}
                    onChange={(id) => {
                      edit(setContactId)(id);
                      setOpportunityId(null);
                    }}
                    onUndo={(id) => setContactId((current) => current === id ? null : current)}
                  />
                ) : (
                  <div id="invoice-contact" className="flex h-control items-center text-body text-text">
                    <ContactName id={contactId} />
                  </div>
                )}
              </Field>
            </div>
            <OpportunityLink key={loadedVersion ?? 'new'} contactId={contactId} value={opportunityId} onChange={edit(setOpportunityId)} saved={!editable} subAccountId={subAccountId} />
          </FormSection>
          <FormSection title={t('money.invoice.detailsTitle')}>
            <Field label={t('money.invoice.name')} htmlFor="invoice-name" error={error?.fieldMessage('name') ?? null}>
              <Input id="invoice-name" maxLength={100} value={name} disabled={!editable} onChange={(e) => edit(setName)(e.target.value)} data-testid="invoice-name" />
            </Field>
            <div className="grid gap-4 sm:grid-cols-3">
              <Field label={t('money.invoice.number')} htmlFor="invoice-prefix" error={error?.fieldMessage('numberPrefix') ?? null}>
                <div className="flex min-w-0">
                  <Input id="invoice-prefix" className="w-24 rounded-e-none" aria-label={t('money.invoice.prefix')} value={prefix} disabled={!editable} placeholder={t('money.invoice.prefixExample')} onChange={(e) => edit(setPrefix)(e.target.value)} data-testid="invoice-prefix" />
                  <Input id="invoice-number" className="min-w-0 flex-1 rounded-s-none border-s-0" readOnly value={invoice?.number.slice(invoice.number.replace(/\d+$/, '').length) ?? ''} placeholder={t('money.invoice.numberNext')} aria-label={t('money.invoice.number')} />
                </div>
              </Field>
              <Field label={t('money.invoice.issuedOn')} htmlFor="invoice-issued" error={error?.fieldMessage('issuedOn') ?? null}>
                <Input id="invoice-issued" type="date" value={issuedOn} disabled={!editable} onChange={(e) => edit(setIssuedOn)(e.target.value)} />
              </Field>
              <Field label={t('money.invoice.dueOn')} htmlFor="invoice-due" error={error?.fieldMessage('dueOn') ?? null}>
                <Input id="invoice-due" type="date" value={due} disabled={!editable || schedule !== null} {...(schedule ? { title: t('money.invoice.dueFromSchedule') } : {})} onChange={(e) => edit(setDueOn)(e.target.value)} />
              </Field>
            </div>
            <div className="flex items-center gap-2">
              <Checkbox id="invoice-partial" checked={allowPartial} disabled={!editable} onCheckedChange={(v) => edit(setAllowPartial)(v === true)} />
              <Label htmlFor="invoice-partial">{t('money.invoice.allowPartial')}</Label>
            </div>
          </FormSection>
          <FormSection
            title={t('money.invoice.itemsTitle')}
            aside={
              <div className="flex items-center gap-2">
                <Switch id="invoice-auto-tax" checked={automaticTax === true} disabled={!editable} onCheckedChange={(v) => edit(setAutomaticTax)(v ? true : null)} data-testid="invoice-auto-tax" />
                <Label htmlFor="invoice-auto-tax">{t('money.invoice.automaticTax')}</Label>
              </div>
            }
          >
            <LinesEditor lines={lines} onChange={edit(setLines)} currency={currency} disabled={!editable} subtotal={false} taxRates={automaticTax === true || taxRates.length === 0 ? null : taxRates} />
            {error?.fieldMessage('lines') ? <p className="text-small text-danger">{error.fieldMessage('lines')}</p> : null}
            <dl className="ms-auto grid w-full max-w-96 grid-cols-2 gap-y-2 text-body" data-testid="invoice-totals">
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
                  {editable ? (
                    <dd className="col-span-2 flex justify-end">
                      <DiscountField value={discount} onChange={edit(setDiscount)} currency={currency} disabled={!editable} error={error?.fieldMessage('discount') ?? null} />
                    </dd>
                  ) : null}
                </>
              ) : editable ? (
                <>
                  <dt />
                  <dd className="text-end">
                    <Button size="sm" variant="ghost" onClick={() => edit(setDiscount)({ kind: 'percent', text: '' })} data-testid="invoice-add-discount">
                      <Icon icon={Plus} size="sm" />
                      {t('money.invoice.addDiscount')}
                    </Button>
                  </dd>
                </>
              ) : null}
              <dt className="text-text-secondary">{t('money.invoice.tax')}</dt>
              <dd className="text-end">{tax ? <Mono className="text-text">{money(tax)}</Mono> : <span className="text-text-muted">{t('money.invoice.previewTaxLater')}</span>}</dd>
              <dt className="text-text-secondary">{t('money.invoice.total')}</dt>
              <dd className="text-end">
                <Mono className="text-text" data-testid="invoice-total">
                  {money({ amountMicros: total, currency })}
                </Mono>
              </dd>
              {amounts ? (
                <>
                  <dt className="text-text-secondary">{t('money.invoice.paid')}</dt>
                  <dd className="text-end">
                    <Mono className="text-text" data-testid="invoice-paid-amount">
                      {money(amounts.paid)}
                    </Mono>
                  </dd>
                  {amounts.refunded.amountMicros > 0 ? (
                    <>
                      <dt className="text-text-secondary">{t('money.invoice.refunded')}</dt>
                      <dd className="text-end">
                        <Mono className="text-text" data-testid="invoice-refunded-amount">
                          {money(amounts.refunded)}
                        </Mono>
                      </dd>
                    </>
                  ) : null}
                </>
              ) : null}
              <dt className="border-t border-border pt-2 text-body-strong text-text">{t('money.invoice.due')}</dt>
              <dd className="border-t border-border pt-2 text-end">
                <Mono className="text-body-strong text-text" data-testid="invoice-due-amount">
                  {amounts ? money(amounts.due) : money({ amountMicros: total, currency })}
                </Mono>
              </dd>
            </dl>
            {schedule ? (
              <ScheduleField value={schedule} onChange={edit(setSchedule)} total={total} currency={currency} disabled={!editable} error={error?.fieldMessage('paymentSchedule') ?? null} money={money} />
            ) : editable ? (
              <div className="flex justify-end">
                <Button size="sm" variant="ghost" onClick={() => edit(setSchedule)(newSchedule(dueOn))} data-testid="invoice-add-schedule">
                  <Icon icon={Plus} size="sm" />
                  {t('money.invoice.addSchedule')}
                </Button>
              </div>
            ) : null}
          </FormSection>
          <FormSection title={t('money.invoice.optionsTitle')}>
            <div className="flex flex-col gap-4">
              <Option id="invoice-terms" label={t('money.invoice.terms')} checked={terms !== null} disabled={!editable} onChange={(on) => edit(setTerms)(on ? '' : null)}>
                {terms !== null ? (
                  <Textarea id="invoice-terms-text" aria-label={t('money.invoice.terms')} rows={4} value={terms} disabled={!editable} onChange={(e) => edit(setTerms)(e.target.value)} className="ms-7 w-auto" data-testid="invoice-terms-text" />
                ) : null}
              </Option>
              <Option id="invoice-late-fees" label={t('money.invoice.lateFees')} hint={lateFee ? null : t('money.invoice.lateFeesHint')} checked={lateFee !== null} disabled={!editable} onChange={(on) => edit(setLateFee)(on ? newLateFee() : null)}>
                {lateFee ? <LateFeeField value={lateFee} onChange={edit(setLateFee)} currency={currency} disabled={!editable} error={error?.fieldMessage('lateFee') ?? null} /> : null}
              </Option>
              <Option id="invoice-tips" label={t('money.invoice.tips')} checked={tips !== null} disabled={!editable} onChange={(on) => edit(setTips)(on ? newTips() : null)}>
                {tips ? <TipsField value={tips} onChange={edit(setTips)} currency={currency} disabled={!editable} error={error?.fieldMessage('tips') ?? null} /> : null}
              </Option>
              <InvoiceAttachments invoice={invoice} disabled={invoice?.status === 'void'} />
            </div>
          </FormSection>
          {invoice && invoice.status !== 'draft' ? <InvoicePayments invoice={invoice} /> : null}
          {invoice ? <InvoiceHistory invoiceId={invoice.id} /> : null}
        </div>
        <div className="min-w-0 border-t border-border bg-surface-subtle px-4 py-6 md:px-6 xl:col-span-5 xl:border-s xl:border-t-0">
          <div className="xl:sticky xl:top-20">
            <InvoicePreview subAccountId={subAccountId} number={invoice?.number ?? null} contactId={contactId} issuedOn={issuedOn} dueOn={due} lines={lines} currency={currency} tax={tax} amounts={amounts} name={name.trim() || null} discount={off > 0 ? { amountMicros: off, currency } : null} total={{ amountMicros: total, currency }} parts={parts} terms={terms?.trim() || null} tips={tips !== null} />
          </div>
        </div>
      </div>
      {invoice && sending ? <SendDialog invoice={invoice} onClose={() => setSending(false)} /> : null}
      {invoice && paying ? <PaymentDialog invoice={invoice} onClose={() => setPaying(false)} /> : null}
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

function OpportunityLink({ contactId, value, onChange, saved, subAccountId }: { contactId: string | null; value: string | null; onChange: (id: string | null) => void; saved: boolean; subAccountId: string }) {
  const { t } = useApp();
  const [on, setOn] = useState(value !== null);
  const theirs = useToolQuery('opportunities.list', !saved && on && contactId ? { filter: { field: 'contactId', op: 'is', value: contactId }, sort: [{ field: 'createdAt', direction: 'desc' }], limit: 50 } : null);
  const linked = useToolQuery('opportunities.get', saved && value ? { id: value } : null);
  if (saved) {
    if (!value) return null;
    return (
      <div className="flex flex-col gap-1.5" data-testid="invoice-opportunity">
        <span className="text-body-medium text-text">{t('money.invoice.opportunity')}</span>
        {linked.data ? (
          <Link className="text-body text-text-accent hover:underline" to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: value }}>
            {linked.data.name}
          </Link>
        ) : (
          <span className="text-body text-text-muted">{linked.error ? t('money.invoice.opportunityHidden') : '…'}</span>
        )}
      </div>
    );
  }
  const options = theirs.data?.opportunities ?? [];
  return (
    <div className="flex flex-col gap-3" data-testid="invoice-opportunity">
      <div className="flex items-center gap-2">
        <Checkbox
          id="invoice-link-opportunity"
          checked={on}
          disabled={!contactId}
          onCheckedChange={(v) => {
            setOn(v === true);
            if (v !== true) onChange(null);
          }}
        />
        <Label htmlFor="invoice-link-opportunity">{t('money.invoice.linkOpportunity')}</Label>
        {!contactId ? <span className="text-small text-text-muted">{t('money.invoice.linkOpportunityFirst')}</span> : null}
      </div>
      {on && contactId ? (
        theirs.data && options.length === 0 ? (
          <p className="text-small text-text-muted">{t('money.invoice.noOpportunities')}</p>
        ) : (
          <Select value={value ?? ''} onValueChange={(v) => onChange(v || null)}>
            <SelectTrigger className="sm:max-w-96" aria-label={t('money.invoice.opportunity')} data-testid="invoice-opportunity-pick">
              <SelectValue placeholder={t('money.invoice.pickOpportunity')} />
            </SelectTrigger>
            <SelectContent>
              {options.map((o) => (
                <SelectItem key={o.id} value={o.id}>
                  {o.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )
      ) : null}
    </div>
  );
}

const SENDABLE: ReadonlySet<Invoice['status']> = new Set(['draft', 'sent', 'overdue', 'partly-paid']);

function SendDialog({ invoice, onClose }: { invoice: Invoice; onClose: () => void }) {
  const { t } = useApp();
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
  const send = async () => {
    setBusy(true);
    const channels: ToolInput<'payments.invoices.send'>['channels'] = [];
    if (email) channels.push('email');
    if (sms) channels.push('sms');
    const toEmail = email ? picked.email : undefined;
    const toPhone = sms ? picked.sms : undefined;
    const to = toEmail || toPhone ? [{ contactId: invoice.contactId, ...(toEmail ? { email: toEmail } : {}), ...(toPhone ? { phone: toPhone } : {}) }] : [];
    const out = await act({
      tool: 'payments.invoices.send',
      input: { ids: [invoice.id], channels, ...(to.length > 0 ? { to } : {}) },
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

const OUTSIDE_METHODS = ['cash', 'check', 'bank-transfer', 'other'] as const;

function PaymentDialog({ invoice, onClose }: { invoice: Invoice; onClose: () => void }) {
  const { t, prefs } = useApp();
  const act = useAct();
  const money = useMoney();
  const [amount, setAmount] = useState<number | null>(invoice.amountDue.amountMicros);
  const tooMuch = amount !== null && amount > invoice.amountDue.amountMicros;
  const [method, setMethod] = useState<(typeof OUTSIDE_METHODS)[number]>('bank-transfer');
  const [note, setNote] = useState('');
  const today = todayIn(prefs.timeZone);
  const [paidOn, setPaidOn] = useState(today);
  const [error, setError] = useState<ToolCallError | null>(null);
  const record = async () => {
    if (amount === null) return;
    const done = await act({
      tool: 'payments.invoices.record-payment',
      input: { id: invoice.id, amount: { amountMicros: amount, currency: invoice.currency }, method, ...(paidOn && paidOn !== today ? { paidOn } : {}), ...(note.trim() ? { note: note.trim() } : {}) },
      done: () => t('money.invoice.paymentRecorded', { number: invoice.number }),
      refresh: REFUND_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.invoice.recordPayment')} closeLabel={t('shell.close')} data-testid="payment-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t('money.invoice.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.invoice.amount')} htmlFor="payment-amount" error={tooMuch ? t('money.invoice.paymentTooMuch', { amount: money(invoice.amountDue) }) : (error?.fieldMessage('amount') ?? null)}>
            <MoneyInput id="payment-amount" value={amount} onChange={setAmount} currency={invoice.currency} />
          </FieldRow>
          <FieldRow label={t('money.invoice.method')} htmlFor="payment-method">
            <Select value={method} onValueChange={(v) => setMethod(v as (typeof OUTSIDE_METHODS)[number])}>
              <SelectTrigger id="payment-method">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {OUTSIDE_METHODS.map((m) => (
                  <SelectItem key={m} value={m}>
                    {t(`money.method.${m}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('money.invoice.paidOn')} htmlFor="payment-paid-on" error={error?.fieldMessage('paidOn') ?? null}>
            <Input id="payment-paid-on" type="date" value={paidOn} max={today} onChange={(e) => setPaidOn(e.target.value)} data-testid="payment-paid-on" />
          </FieldRow>
          <FieldRow label={t('money.invoice.note')} htmlFor="payment-note">
            <Input id="payment-note" value={note} onChange={(e) => setNote(e.target.value)} />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={amount === null || amount <= 0 || tooMuch} onClick={() => void record()} data-testid="payment-submit">
              {t('money.invoice.recordPayment')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
