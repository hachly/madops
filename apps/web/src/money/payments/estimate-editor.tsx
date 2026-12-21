// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, Icon, Input, Label, Notice, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, FileText, LayoutTemplate, Pencil, Save, Send } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { ContactName, contactName, errorOf, todayIn, useAct, useLocalDate, useMoney } from '../common.tsx';
import { CurrencyWait, InvoicePreview, useBusiness, useDocumentCurrency } from './invoice-preview.tsx';
import { dayAfter } from './invoice-terms.tsx';
import { draftOf, draftOfGiven, LinesEditor, linesInput, newLine, useLinePricing, type LineDraft } from './lines-editor.tsx';
import { SaveAsTemplateDialog } from '../../shared/templates/save-as-template.tsx';
import { TemplatePickerButton } from '../../shared/templates/template-picker.tsx';
import { PAYMENT_READS, TONE } from './types.ts';
import { SendTo, type Address, type SendChannel } from './send-to.tsx';

type Estimate = ToolOutput<'payments.estimates.get'>;
type SendResult = ToolOutput<'payments.estimates.send'>['results'][number];

export function EstimateScreen() {
  const { subAccountId, estimateId } = useParams({ strict: false });
  const { contactId } = useSearch({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !estimateId) return <ModulePage module="payments" />;
  return <EstimateEditor key={estimateId} subAccountId={subAccountId} estimateId={estimateId === 'new' ? null : estimateId} forContact={contactId ?? null} />;
}

const ESTIMATE_READS = [...PAYMENT_READS, 'payments.estimates.get'] as const;

function useEstimate(id: string | null): { estimate: Estimate | null; error: ToolCallError | null; missing: boolean; refresh: () => void } {
  const read = useToolQuery('payments.estimates.get', id ? { id } : null);
  const error = read.error ?? null;
  return { estimate: read.data ?? null, error, missing: error?.code === 'not_found', refresh: () => void read.refresh() };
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

function FormSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-4">
      <h2 className="min-w-0 text-title-sm text-text">{title}</h2>
      {children}
    </section>
  );
}

const EDITABLE: ReadonlySet<Estimate['status']> = new Set(['draft', 'sent', 'expired']);

function EstimateEditor({ subAccountId, estimateId, forContact }: { subAccountId: string; estimateId: string | null; forContact: string | null }) {
  const { t, prefs } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const navigate = useNavigate();
  const money = useMoney();
  const read = useEstimate(estimateId);
  const estimate = read.estimate;
  const business = useBusiness(subAccountId);
  const [templateCurrency, setTemplateCurrency] = useState<string | null>(null);
  const place = useDocumentCurrency(estimate?.total.currency ?? templateCurrency);
  const currency = place.currency ?? '';
  const { sumOf } = useLinePricing(currency);

  const [contactId, setContactId] = useState<string | null>(estimateId === null ? forContact : null);
  const [expiresOn, setExpiresOn] = useState(() => todayIn(prefs.timeZone, 30));
  const [convert, setConvert] = useState(true);
  const [lines, setLines] = useState<LineDraft[]>(() => [newLine()]);
  const [loaded, setLoaded] = useState<string | null>(null);
  const [dirty, setDirty] = useState(estimateId === null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [sending, setSending] = useState(false);
  const [converting, setConverting] = useState(false);
  const [savingTemplate, setSavingTemplate] = useState(false);
  const chosen = useToolQuery('contacts.get', contactId ? { id: contactId } : null);
  const chosenName = chosen.data ? contactName(chosen.data) : undefined;

  const stamp = estimate ? JSON.stringify([estimate.lines.map((l) => [l.id, l.quantity, l.optional]), estimate.expiresOn, estimate.convertToInvoice, estimate.status, estimate.recipients.map((r) => r.contactId)]) : null;
  useEffect(() => {
    if (!estimate || stamp === loaded) return;
    setLoaded(stamp);
    setContactId(estimate.recipients[0]?.contactId ?? null);
    setExpiresOn(estimate.expiresOn);
    setConvert(estimate.convertToInvoice);
    setLines(estimate.lines.length ? estimate.lines.map(draftOf) : [newLine()]);
    setDirty(false);
  }, [estimate, stamp, loaded]);

  const editable = estimate === null || EDITABLE.has(estimate.status);
  const edit = <T,>(set: (v: T) => void) => (v: T) => {
    set(v);
    setDirty(true);
  };
  const several = (estimate?.recipients.length ?? 0) > 1;

  const save = async (): Promise<Estimate | null> => {
    setError(null);
    if (!contactId) {
      setError(errorOf(new Error(t('money.invoice.needContact'))));
      return null;
    }
    setBusy(true);
    try {
      const input = linesInput(lines, currency);
      if (estimateId === null) {
        const { data } = await api.change('payments.estimates.create', { contactIds: [contactId], lines: input, expiresOn, convertToInvoice: convert });
        api.cache.invalidate(...ESTIMATE_READS);
        toast({ message: t('money.estimate.created', { number: data.number }) });
        void navigate({ to: '/s/$subAccountId/payments/estimates/$estimateId', params: { subAccountId, estimateId: data.id } });
        return data;
      }
      const saved = await act({
        tool: 'payments.estimates.update',
        input: { id: estimateId, lines: input, expiresOn, convertToInvoice: convert, ...(several ? {} : { contactIds: [contactId] }) },
        done: (data) => t('money.estimate.saved', { number: data.number }),
        refresh: ESTIMATE_READS,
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
      if (tpl.expiryDays !== null) setExpiresOn(dayAfter(todayIn(prefs.timeZone), tpl.expiryDays));
      if (tpl.convertToInvoice !== null) setConvert(tpl.convertToInvoice);
      setDirty(true);
      toast({ message: t('money.invoice.fromTemplate', { name: tpl.name }) });
    } catch (caught) {
      setError(errorOf(caught));
    }
  };

  const convertNow = async () => {
    if (!estimate) return;
    setConverting(true);
    const out = await act({
      tool: 'payments.estimates.convert',
      input: { id: estimate.id },
      done: (data) => t('money.estimate.converted', { number: data.invoice.number }),
      refresh: ESTIMATE_READS,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setConverting(false);
    if (out) void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: out.invoice.id } });
  };

  if (estimateId !== null && read.error && !read.missing && !estimate)
    return (
      <div className="p-6">
        <Notice tone="danger" title={t('money.readError')} description={read.error.message} action={<Button size="sm" onClick={read.refresh}>{t('records.retry')}</Button>} />
      </div>
    );
  if (estimateId !== null && read.missing)
    return (
      <div className="p-6">
        <Notice tone="warning" title={t('money.estimate.notFound')} />
      </div>
    );
  if (estimateId !== null && !estimate)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-64 w-full" />
      </div>
    );
  if (place.currency === null) return <CurrencyWait error={place.error} retry={place.retry} />;

  const subtotal = sumOf(lines);
  const tax = estimate && !dirty ? addMicros(...estimate.lines.filter((l) => !l.optional).map((l) => l.tax.amountMicros)) : null;
  const canSend = estimate !== null && (estimate.status === 'draft' || estimate.status === 'sent');

  return (
    <div className="flex min-h-full flex-col bg-surface" data-testid="estimate-editor">
      <div className="sticky top-0 z-20 flex min-h-pane-header shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border bg-surface px-4 py-2 md:flex-nowrap md:px-6 md:py-0">
        <Button variant="ghost" asChild>
          <Link to="/s/$subAccountId/payments" params={{ subAccountId }} search={{ type: 'estimates' }} data-testid="estimate-back">
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            {t('money.invoice.back')}
          </Link>
        </Button>
        <div className="flex min-w-0 flex-1 items-center justify-center gap-2">
          <h1 className="truncate text-heading text-text">{estimate ? t('money.estimate.title', { number: estimate.number }) : t('money.estimate.new')}</h1>
          {estimate ? <EstimateStatus estimate={estimate} /> : null}
        </div>
        <div className="flex shrink-0 flex-wrap items-center justify-end gap-2 max-md:basis-full">
          {estimate ? (
            <Button variant="ghost" onClick={() => setSavingTemplate(true)} data-testid="estimate-save-template">
              <Icon icon={LayoutTemplate} size="sm" />
              <span className="max-sm:sr-only">{t('money.invoice.saveTemplate')}</span>
            </Button>
          ) : null}
          {estimateId === null ? <TemplatePickerButton type="estimate" sources={['saved']} onChoose={(card) => void startFrom(card.id)} testId="estimate-from-template" /> : null}
          {estimate?.invoiceId ? (
            <Button asChild>
              <Link to="/s/$subAccountId/payments/invoices/$invoiceId" params={{ subAccountId, invoiceId: estimate.invoiceId }} data-testid="estimate-invoice">
                <Icon icon={FileText} size="sm" />
                <span className="max-sm:sr-only">{t('money.estimate.openInvoice')}</span>
              </Link>
            </Button>
          ) : estimate && estimate.status !== 'declined' && estimate.status !== 'draft' ? (
            <Button disabled={busy || converting || dirty} onClick={() => void convertNow()} data-testid="estimate-convert">
              <Icon icon={FileText} size="sm" />
              <span className="max-sm:sr-only">{t('money.estimate.convertNow')}</span>
            </Button>
          ) : null}
          {estimate && editable ? (
            <Button onClick={() => void save()} disabled={busy || !dirty} data-testid="estimate-save">
              <Icon icon={Save} size="sm" />
              <span className="max-sm:sr-only">{t('money.invoice.save')}</span>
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
              data-testid="estimate-send"
            >
              <Icon icon={Send} size="sm" />
              {estimate?.status === 'sent' ? t('money.invoice.sendAgain') : t('money.invoice.send')}
            </Button>
          ) : null}
          {estimateId === null ? (
            <Button variant="primary" disabled={busy} onClick={() => void save()} data-testid="estimate-create">
              <Icon icon={Save} size="sm" />
              {t('money.estimate.create')}
            </Button>
          ) : null}
        </div>
      </div>
      <div className="grid flex-1 xl:grid-cols-11">
        <div className="flex min-w-0 flex-col gap-8 px-4 py-6 md:px-6 xl:col-span-6">
          {error?.beyond('expiresOn', 'lines') ? <Notice tone="danger" title={t('money.estimate.refused')} description={error.beyond('expiresOn', 'lines')} data-testid="estimate-error" /> : null}
          {estimate?.status === 'declined' ? (
            <Notice tone="warning" title={t('money.estimate.declinedTitle')} description={estimate.declineReason ? t('money.estimate.declinedWhy', { reason: estimate.declineReason }) : t('money.estimate.declinedNoReason')} data-testid="estimate-declined" />
          ) : null}
          <FormSection title={t('money.invoice.whoTitle')}>
            <div className="grid gap-6 sm:grid-cols-2">
              <div className="flex flex-col gap-1.5">
                <span className="text-body-medium text-text">{t('money.invoice.business')}</span>
                <div className="flex h-control items-center justify-between gap-2">
                  <span className="truncate text-body text-text">{business.name}</span>
                  <Button asChild size="icon-sm" variant="ghost">
                    <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'business-profile' }} aria-label={t('money.invoice.editBusiness')}>
                      <Icon icon={Pencil} size="sm" />
                    </Link>
                  </Button>
                </div>
              </div>
              <Field label={several ? t('money.estimate.recipients') : t('money.invoice.contact')} htmlFor="estimate-contact" error={error?.fieldMessage('contactIds') ?? null}>
                {several || !editable ? (
                  <div id="estimate-contact" className="flex min-h-control flex-wrap items-center gap-x-3 text-body text-text">
                    {(estimate?.recipients ?? []).map((r) => (
                      <ContactName key={r.contactId} id={r.contactId} />
                    ))}
                  </div>
                ) : (
                  <RecordPicker id="estimate-contact" kind={contactKind} value={contactId} {...(chosenName ? { valueLabel: chosenName } : {})} onChange={(id) => edit(setContactId)(id)} label={t('money.invoice.contact')} />
                )}
              </Field>
            </div>
          </FormSection>
          <FormSection title={t('money.estimate.detailsTitle')}>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label={t('money.estimate.number')} htmlFor="estimate-number">
                <Input id="estimate-number" readOnly value={estimate?.number ?? ''} placeholder={t('money.invoice.previewDraft')} />
              </Field>
              <Field label={t('money.estimate.expiresOn')} htmlFor="estimate-expires" error={error?.fieldMessage('expiresOn') ?? null}>
                <Input id="estimate-expires" type="date" value={expiresOn} disabled={!editable} onChange={(e) => edit(setExpiresOn)(e.target.value)} />
              </Field>
            </div>
            <div className="flex items-center gap-2">
              <Checkbox id="estimate-convert" checked={convert} disabled={!editable} onCheckedChange={(v) => edit(setConvert)(v === true)} />
              <Label htmlFor="estimate-convert">{t('money.estimate.convert')}</Label>
            </div>
          </FormSection>
          <FormSection title={t('money.invoice.itemsTitle')}>
            <LinesEditor lines={lines} onChange={edit(setLines)} currency={currency} disabled={!editable} subtotal={false} optionalLines />
            {error?.fieldMessage('lines') ? <p className="text-small text-danger">{error.fieldMessage('lines')}</p> : null}
            <dl className="ms-auto grid w-full max-w-80 grid-cols-2 gap-y-2 text-body" data-testid="estimate-totals">
              <dt className="text-text-secondary">{t('money.lines.subtotal')}</dt>
              <dd className="text-end font-mono text-mono text-text">{money({ amountMicros: subtotal, currency })}</dd>
              <dt className="text-text-secondary">{t('money.invoice.tax')}</dt>
              <dd className="text-end">{tax !== null ? <span className="font-mono text-mono text-text">{money({ amountMicros: tax, currency })}</span> : <span className="text-text-muted">{t('money.invoice.previewTaxLater')}</span>}</dd>
              <dt className="border-t border-border pt-2 text-body-strong text-text">{t('money.estimate.value')}</dt>
              <dd className="border-t border-border pt-2 text-end font-mono text-body-strong text-text" data-testid="estimate-total">
                {estimate && !dirty ? money(estimate.total) : money({ amountMicros: addMicros(subtotal, tax ?? 0), currency })}
              </dd>
            </dl>
          </FormSection>
        </div>
        <div className="min-w-0 border-t border-border bg-surface-subtle px-4 py-6 md:px-6 xl:col-span-5 xl:border-s xl:border-t-0">
          <div className="xl:sticky xl:top-20">
            <InvoicePreview
              kind="estimate"
              subAccountId={subAccountId}
              number={estimate?.number ?? null}
              contactId={contactId}
              issuedOn={todayIn(prefs.timeZone)}
              dueOn={expiresOn}
              lines={lines}
              currency={currency}
              tax={tax !== null ? { amountMicros: tax, currency } : null}
            />
          </div>
        </div>
      </div>
      {estimate && sending ? <SendEstimateDialog estimate={estimate} onClose={() => setSending(false)} /> : null}
      {estimate && savingTemplate ? (
        <SaveAsTemplateDialog
          open
          onClose={() => setSavingTemplate(false)}
          defaultName={estimate.number}
          tool="payments.invoice-templates.save"
          input={(templateName) => ({ name: templateName, estimateId: estimate.id })}
          testPrefix="estimate-template"
        />
      ) : null}
    </div>
  );
}

export function EstimateStatus({ estimate }: { estimate: Pick<Estimate, 'status' | 'invoiceId'> }) {
  const { t } = useApp();
  if (estimate.invoiceId)
    return (
      <Badge tone="accent" data-testid="estimate-status">
        {t('money.estimate.view.invoiced')}
      </Badge>
    );
  return (
    <Badge tone={TONE[estimate.status] ?? 'neutral'} data-testid="estimate-status">
      {t(`money.status.${estimate.status}` as MessageKey)}
    </Badge>
  );
}

function SendEstimateDialog({ estimate, onClose }: { estimate: Estimate; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const localDate = useLocalDate();
  const ids = estimate.recipients.map((r) => r.contactId);
  const several = ids.length > 1;
  const people = useToolQuery('contacts.list', { ids, limit: ids.length, count: false });
  const known = people.data !== undefined;
  const rows = new Map((people.data?.contacts ?? []).map((c) => [c.id, c]));
  const addressesOf = (contactId: string, channel: SendChannel): readonly Address[] | undefined => {
    const row = rows.get(contactId);
    return channel === 'email' ? row?.emails : row?.phones;
  };
  const reaches = (channel: SendChannel) => ids.some((contactId) => addressesOf(contactId, channel)?.length !== 0);
  const byEmail = reaches('email');
  const byText = reaches('sms');
  const [email, setEmail] = useState(true);
  const [sms, setSms] = useState(false);
  useEffect(() => {
    if (!known) return;
    setEmail(byEmail);
    setSms(!byEmail && byText);
  }, [known, byEmail, byText]);
  const [picked, setPicked] = useState<Readonly<Record<string, string>>>({});
  const [results, setResults] = useState<SendResult[] | null>(null);
  const [busy, setBusy] = useState(false);
  const send = async () => {
    setBusy(true);
    const channels: SendChannel[] = [];
    if (email) channels.push('email');
    if (sms) channels.push('sms');
    const to = ids.flatMap((contactId) => {
      const toEmail = email ? picked[`email:${contactId}`] : undefined;
      const toPhone = sms ? picked[`sms:${contactId}`] : undefined;
      return toEmail || toPhone ? [{ contactId, ...(toEmail ? { email: toEmail } : {}), ...(toPhone ? { phone: toPhone } : {}) }] : [];
    });
    const out = await act({
      tool: 'payments.estimates.send',
      input: { id: estimate.id, channels, ...(to.length > 0 ? { to } : {}) },
      done: (data) => (data.results.some((r) => r.sent) ? t('money.estimate.sent', { number: estimate.number }) : t('money.estimate.notSent', { number: estimate.number })),
      refresh: ESTIMATE_READS,
      undoable: false,
    });
    setBusy(false);
    const got = out?.results ?? null;
    if (got && got.length > 0 && got.every((r) => r.sent)) onClose();
    else setResults(got);
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.estimate.sendTitle', { number: estimate.number })} description={t('money.estimate.sendDescription', { date: localDate(estimate.expiresOn) })} closeLabel={t('shell.close')} data-testid="estimate-send-dialog">
        <div className="flex flex-col gap-3">
          {(['email', 'sms'] as const).map((channel) => (
            <div key={channel} className="flex items-start gap-2">
              <Checkbox
                id={`estimate-send-${channel}`}
                className="mt-0.5"
                checked={channel === 'email' ? email : sms}
                disabled={known && !(channel === 'email' ? byEmail : byText)}
                onCheckedChange={(v) => (channel === 'email' ? setEmail(v === true) : setSms(v === true))}
              />
              <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                <Label htmlFor={`estimate-send-${channel}`}>{t(channel === 'email' ? 'money.invoice.sendByEmail' : 'money.invoice.sendByText')}</Label>
                {known
                  ? ids.map((contactId) => {
                      const row = rows.get(contactId);
                      return (
                        <SendTo
                          key={contactId}
                          contactId={contactId}
                          channel={channel}
                          name={several ? (row ? contactName(row) || t('shared.record.unnamed') : t('money.contactHidden')) : null}
                          addresses={addressesOf(contactId, channel)}
                          value={picked[`${channel}:${contactId}`] ?? null}
                          onPick={(value) => setPicked((now) => ({ ...now, [`${channel}:${contactId}`]: value }))}
                        />
                      );
                    })
                  : null}
              </div>
            </div>
          ))}
          {results
            ? results
                .filter((r) => !r.sent)
                .map((r) => (
                  <Notice key={`${r.contactId}-${r.channel}`} tone="warning" title={t('money.invoice.channelNotSent', { channel: t(`money.channel.${r.channel}`) })} description={
                      <span>
                        <ContactName id={r.contactId} />
                        {r.reason ? `: ${r.reason}` : ''}
                      </span>
                    }
                  />
                ))
            : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || (!email && !sms)} onClick={() => void send()} data-testid="estimate-send-submit">
              <Icon icon={Send} size="sm" />
              {t('money.invoice.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
