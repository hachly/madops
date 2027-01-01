// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept } from '@mados/shared/text-direction';
import { share } from '@mados/shared/money';
import { Button, Icon, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Download, Paperclip } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError, mayHaveGone } from '../../api/tools.ts';
import { addMicros } from '../../i18n/format.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { errorOf, useLocalDate, useMoney, type Money } from '../common.tsx';
import { BankCheckFrame, bankCheckOver, CardFieldsFrame } from './bank-check.tsx';
import { payWords } from './checkout-theme.ts';
import { feeFor } from './processing-fee.ts';
import { useTaxRows } from './invoice-terms.tsx';
import { downloadPdf } from './prose.ts';
import { taxIncluded } from './types.ts';
import { LinkFailed, VisitorPage, pageBusiness } from './visitor-page.tsx';

type InvoicePage = ToolOutput<'payments.invoice-pages.get'>;
type PageInvoice = InvoicePage['invoice'];

interface Made {
  amount: Money;
  tip: Money;
  fee: Money;
  processing: boolean;
}

export function tipChoices(tips: PageInvoice['tips'], paying: number, currency: string): { label: { percent: string } | { amountMicros: number }; micros: number }[] {
  if (!tips) return [];
  if (tips.percentBps) return tips.percentBps.map((bps) => ({ label: { percent: String(bps / 100) }, micros: share(paying, bps, 10_000, currency) }));
  return (tips.amounts ?? []).map((m) => ({ label: { amountMicros: m.amountMicros }, micros: m.amountMicros }));
}

const openFile = async (client: VisitorClient, token: string, fileId: string) => window.location.assign((await client.call('payments.invoice-pages.file', { token, fileId })).url);

export function InvoicePayScreen() {
  const { t } = useApp();
  const money = useMoney();
  const localDate = useLocalDate();
  const taxRows = useTaxRows();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<InvoicePage | null>(null);
  const [failure, setFailure] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [check, setCheck] = useState<string | null>(null);
  const [tip, setTip] = useState<number | null>(null);
  const [part, setPart] = useState<{ micros: number | null } | null>(null);
  const [made, setMade] = useState<Made | null>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  const [unsure, setUnsure] = useState<ToolInput<'payments.invoices.pay'> | null>(null);
  useFieldsHeight(frame);
  const checkFrame = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    if (!token) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.invoice-pages.get', { token })).then((found) => {
      if (!live) return;
      if (found.error) setFailure(found.error);
      else {
        setClient(found.client);
        setPage(found.data);
        found.client.tell('payments.invoice-pages.view', { token });
        const asked = new URL(window.location.href);
        const fileId = asked.searchParams.get('file');
        if (fileId) {
          asked.searchParams.delete('file');
          window.history.replaceState(window.history.state, '', asked);
          void openFile(found.client, token, fileId).catch(() => null);
        }
      }
    });
    return () => {
      live = false;
    };
  }, [token]);

  const inv = page?.invoice;
  const receipt = page?.receipt !== false;
  const paying = inv ? (part ? { amountMicros: part.micros ?? 0, currency: inv.dueNow.currency } : inv.dueNow) : null;
  const wrongPart = part !== null && inv !== undefined && !(part.micros !== null && part.micros > 0 && part.micros >= (inv.leastPart?.amountMicros ?? 0) && part.micros <= inv.amountDue.amountMicros);
  const tips = inv && paying ? tipChoices(inv.tips, paying.amountMicros, paying.currency) : [];
  const tipMicros = tip === null ? 0 : (tips[tip]?.micros ?? 0);
  const fee = paying ? feeFor(page?.processingFee, paying.amountMicros, paying.currency, 'card') : null;
  const charge = paying ? { amountMicros: addMicros(paying.amountMicros, tipMicros, fee?.amountMicros ?? 0), currency: paying.currency } : null;

  const pay = async () => {
    if (!client || !token) return;
    setBusy(true);
    setError(null);
    const paidBefore = page?.invoice.amountPaid.amountMicros ?? 0;
    let sent = unsure;
    try {
      sent = unsure ?? { token, card: await tokenizeCard(frame.current, t('money.card.fieldsSilent')), ...(paying ? { amount: paying } : {}), ...(inv ? { version: inv.version } : {}), ...(tip === null ? {} : { tip }), ...(fee === null ? {} : { confirmFee: fee }) };
      const done = await client.call('payments.invoices.pay', sent);
      sent = null;
      setUnsure(null);
      let through = done.payment.status !== 'failed';
      if (done.payment.check) {
        setCheck(done.payment.check.url);
        const over = await bankCheckOver(checkFrame);
        setCheck(null);
        if (!over.ok) {
          through = false;
          setError(over.message ?? t('money.check.failed'));
        }
      }
      const after = await client.call('payments.invoice-pages.get', { token });
      if (through) {
        const counted = done.payment.status === 'succeeded' || after.invoice.amountPaid.amountMicros > paidBefore;
        setMade({ amount: done.payment.amount, tip: done.payment.tip, fee: done.payment.fee, processing: !counted });
        setTip(null);
        setPart(null);
      }
      setPage(after);
    } catch (caught) {
      const mayBePaid = mayHaveGone(caught);
      const changed = caught instanceof ToolCallError && caught.fieldMessage('version') !== null;
      let went = false;
      if (mayBePaid || changed || (caught instanceof ToolCallError && caught.fieldMessage('confirmFee'))) {
        const again = await client.call('payments.invoice-pages.get', { token }).catch(() => null);
        if (again) setPage(again);
        if (changed) setPart(null);
        went = (again?.invoice.amountPaid.amountMicros ?? 0) > paidBefore;
      }
      setUnsure(mayBePaid && !went ? sent : null);
      if (!went && !(mayBePaid && sent)) setError(changed ? t('money.invoicePay.changed') : errorOf(caught).message);
    }
    setBusy(false);
  };

  const subtotal = inv ? addMicros(...inv.lines.map((l) => l.unitAmount.amountMicros * l.quantity)) : 0;
  const settled = inv ? inv.status === 'paid' || inv.status === 'processing' || inv.amountDue.amountMicros <= 0 : false;
  return (
    <VisitorPage title={inv ? (inv.name ?? (page?.title ? t('money.invoicePay.titleNamed', { title: page.title, number: inv.number }) : t('money.invoicePay.title', { number: inv.number }))) : t('money.checkout.title')} testId="invoice-pay" theme={page?.theme} business={pageBusiness(page)}>
      {failure ? (
        <LinkFailed error={failure} title={t('money.invoicePay.notFound')} description={t('money.invoicePay.notFoundDescription')} />
      ) : page === null || inv === undefined ? (
        <p className="text-body text-text-muted">{t('money.checkout.loading')}</p>
      ) : (
        <div className="flex flex-col gap-3">
          <p className="text-body text-text-muted" data-testid="invoice-pay-from">
            {inv.name ? t('money.invoicePay.numberFrom', { number: inv.number, date: localDate(inv.dueOn) }) : t('money.invoicePay.from', { date: localDate(inv.dueOn) })}
          </p>
          <dl className="grid grid-cols-2 gap-x-4 text-body" data-testid="invoice-pay-to">
            {inv.billedTo ? (
              <div className="flex min-w-0 flex-col">
                <dt className="text-small text-text-muted">{t('money.invoice.previewTo')}</dt>
                <dd className="whitespace-pre-line wrap-anywhere">{inv.billedTo}</dd>
              </div>
            ) : null}
            <div className="flex flex-col">
              <dt className="text-small text-text-muted">{t('money.invoice.issuedOn')}</dt>
              <dd>{localDate(inv.issuedOn)}</dd>
            </div>
          </dl>
          <ul className="flex flex-col gap-1">
            {inv.lines.map((line) => (
              <li key={line.id} className="flex items-center justify-between text-body">
                <bdi>{line.quantity === 1 ? line.description : `${line.quantity} × ${line.description}`}</bdi>
                <span>{money({ amountMicros: line.unitAmount.amountMicros * line.quantity, currency: line.unitAmount.currency })}</span>
              </li>
            ))}
          </ul>
          <dl className="flex flex-col gap-1 border-t border-border pt-2 text-body">
            {inv.discountTotal.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted" data-testid="invoice-pay-discount">
                <dt>{t('money.invoicePay.discount')}</dt>
                <dd>−{money(inv.discountTotal)}</dd>
              </div>
            ) : null}
            {taxRows(inv.taxes, taxIncluded(subtotal, inv.discountTotal.amountMicros, inv.tax.amountMicros, inv.total.amountMicros)).map((row) => (
              <div key={row.label} className="flex justify-between text-text-muted" data-testid="invoice-pay-tax">
                <dt>{row.label}</dt>
                <dd>{money(row.amount)}</dd>
              </div>
            ))}
            <div className="flex justify-between">
              <dt>{t('money.checkout.total')}</dt>
              <dd>{money(inv.total)}</dd>
            </div>
            {inv.amountPaid.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted">
                <dt>{t('money.invoicePay.amountPaid')}</dt>
                <dd>{money(inv.amountPaid)}</dd>
              </div>
            ) : null}
            {inv.amountRefunded.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted" data-testid="invoice-pay-refunded">
                <dt>{t('money.invoice.refunded')}</dt>
                <dd>−{money(inv.amountRefunded)}</dd>
              </div>
            ) : null}
            <div className="flex justify-between font-medium">
              <dt>{t('money.invoicePay.amountDue')}</dt>
              <dd>{money(inv.amountDue)}</dd>
            </div>
          </dl>
          {inv.paymentSchedule ? (
            <section className="flex flex-col gap-1" aria-label={t('money.invoicePay.schedule')} data-testid="invoice-pay-schedule">
              <h2 className="text-body-medium text-text">{t('money.invoicePay.schedule')}</h2>
              <ol className="flex flex-col gap-1">
                {inv.paymentSchedule.map((part, i) => (
                  <li key={part.id} className="flex items-center justify-between gap-3 text-body" data-testid={`invoice-pay-part-${i}`}>
                    <span className="min-w-0 truncate">{part.deposit ? t('money.invoicePay.depositPart', { date: localDate(part.dueOn) }) : t('money.invoicePay.part', { n: i + 1, date: localDate(part.dueOn) })}</span>
                    <span className="flex shrink-0 items-center gap-3">
                      <span className={part.status === 'overdue' ? 'text-small text-danger' : 'text-small text-text-muted'}>{t(`money.terms.partStatus.${part.status}` as MessageKey)}</span>
                      {part.paid.amountMicros > 0 && part.paid.amountMicros < part.amount.amountMicros ? (
                        <span className={part.status === 'overdue' ? 'text-small text-danger' : 'text-small text-text-muted'} data-testid={`invoice-pay-part-${i}-left`}>
                          {t('money.invoicePay.partLeft', { amount: money({ amountMicros: part.amount.amountMicros - part.paid.amountMicros, currency: part.amount.currency }) })}
                        </span>
                      ) : null}
                      <span>{money(part.amount)}</span>
                    </span>
                  </li>
                ))}
              </ol>
            </section>
          ) : null}
          {inv.terms ? (
            <section className="flex flex-col gap-1" aria-label={t('money.invoicePay.terms')}>
              <h2 className="text-body-medium text-text">{t('money.invoicePay.terms')}</h2>
              <p className="whitespace-pre-line text-small text-text-secondary">{figuresKept(inv.terms)}</p>
            </section>
          ) : null}
          {client && token && inv.attachments.length > 0 ? <Files client={client} token={token} files={inv.attachments} /> : null}
          {check ? (
            <div className="flex flex-col gap-3">
              <Notice tone="info" title={t('money.check.title')} />
              <BankCheckFrame url={check} title={t('money.check.title')} frame={checkFrame} />
            </div>
          ) : made ? (
            <PaidNow made={made} invoice={inv} settled={settled} onPayNext={() => setMade(null)} />
          ) : inv.status === 'void' ? (
            <Notice tone="danger" title={t('money.invoicePay.void')} />
          ) : inv.status === 'refunded' ? (
            <Notice tone="info" title={t('money.invoicePay.refunded')} />
          ) : settled && inv.status === 'partly-refunded' ? (
            <Notice tone="info" title={t('money.invoicePay.partRefunded', { amount: money(inv.amountRefunded) })} />
          ) : settled ? (
            <Notice
              tone={inv.status === 'processing' ? 'info' : 'success'}
              title={t(inv.status === 'processing' ? 'money.invoicePay.processingTitle' : 'money.checkout.paid')}
              description={inv.status === 'processing' ? t(receipt ? 'money.checkout.processing' : 'money.checkout.unconfirmed') : receipt ? t('money.checkout.paidDescription') : undefined}
            />
          ) : (
            <form
              className="flex flex-col gap-3"
              onSubmit={(e) => {
                e.preventDefault();
                void pay();
              }}
            >
              {page.fieldsUrl ? (
                <>
                  {inv.leastPart && !unsure ? (
                    <fieldset className="flex flex-col gap-2" data-testid="invoice-pay-part">
                      <legend className="mb-2 text-body-medium text-text">{t('money.invoicePay.amountTitle')}</legend>
                      <div className="flex flex-wrap gap-2">
                        <Button type="button" size="sm" variant={part ? 'secondary' : 'primary'} aria-pressed={part === null} onClick={() => setPart(null)}>
                          {money(inv.dueNow)}
                        </Button>
                        <Button type="button" size="sm" variant={part ? 'primary' : 'secondary'} aria-pressed={part !== null} onClick={() => setPart((now) => now ?? { micros: null })} data-testid="invoice-pay-other">
                          {t('money.invoicePay.otherAmount')}
                        </Button>
                      </div>
                      {part ? (
                        <>
                          <MoneyInput value={part.micros} onChange={(micros) => setPart({ micros })} currency={inv.dueNow.currency} label={t('money.invoicePay.otherAmount')} id="invoice-pay-amount" />
                          <p className="text-small text-text-muted">
                            {inv.leastPart.amountMicros > 0 ? t('money.invoicePay.between', { least: money(inv.leastPart), most: money(inv.amountDue) }) : t('money.invoicePay.upTo', { most: money(inv.amountDue) })}
                          </p>
                        </>
                      ) : null}
                    </fieldset>
                  ) : null}
                  {tips.length > 0 && charge && !unsure ? (
                    <fieldset className="flex flex-col gap-2" data-testid="invoice-pay-tips">
                      <legend className="mb-2 text-body-medium text-text">{t('money.invoicePay.tipTitle')}</legend>
                      <div className="flex flex-wrap gap-2">
                        {[null, ...tips.map((_, i) => i)].map((i) => {
                          const choice = i === null ? null : tips[i];
                          const label =
                            choice === null || choice === undefined
                              ? t('money.invoicePay.noTip')
                              : 'percent' in choice.label
                                ? t('money.invoicePay.tipPercent', { percent: choice.label.percent, amount: money({ amountMicros: choice.micros, currency: charge.currency }) })
                                : money({ amountMicros: choice.micros, currency: charge.currency });
                          return (
                            <Button key={i ?? 'none'} type="button" size="sm" variant={tip === i ? 'primary' : 'secondary'} aria-pressed={tip === i} onClick={() => setTip(i)} data-testid={`invoice-pay-tip-${i ?? 'none'}`}>
                              {label}
                            </Button>
                          );
                        })}
                      </div>
                    </fieldset>
                  ) : null}
                  <CardFieldsFrame url={page.fieldsUrl} title={t('money.checkout.fields')} frame={frame} hidden={unsure !== null} />
                  {fee && !unsure ? (
                    <dl className="flex justify-between text-body text-text-muted" data-testid="invoice-pay-fee">
                      <dt>{t('money.fees.line')}</dt>
                      <dd>{money(fee)}</dd>
                    </dl>
                  ) : null}
                  {unsure ? (
                    <Notice tone="warning" title={t('money.invoicePay.unsure')} description={t('money.invoicePay.unsureDescription')} />
                  ) : error ? (
                    <Notice tone="danger" title={t('money.checkout.refused')} description={error} />
                  ) : null}
                  <Button variant="primary" type="submit" disabled={busy || wrongPart}>
                    {unsure ? t('money.invoicePay.unsureRetry') : payWords(page?.theme, money(charge ?? inv.amountDue)) ?? t('money.checkout.pay', { total: money(charge ?? inv.amountDue) })}
                  </Button>
                </>
              ) : page.manualMethods.length === 0 ? (
                <Notice tone="danger" title={t('money.invoicePay.closed', { business: page.business })} />
              ) : null}
              {page.manualMethods.length > 0 ? (
                <section className="flex flex-col gap-2 border-t border-border pt-3" aria-labelledby="invoice-pay-methods" data-testid="invoice-pay-manual">
                  <h2 id="invoice-pay-methods" className="text-body-medium text-text">{page.fieldsUrl ? t('money.invoicePay.otherWays') : t('money.invoicePay.howToPay', { total: money(paying ?? inv.amountDue) })}</h2>
                  {page.manualMethods.map((m) => (
                    <div key={m.method} className="flex flex-col gap-0.5 rounded-md border border-border p-3" data-testid={`invoice-pay-manual-${m.method}`}>
                      <span className="text-body-medium text-text">{t(`money.invoicePay.manual.${m.method}` as MessageKey)}</span>
                      {m.instructions ? <p className="whitespace-pre-line text-body text-text-secondary">{figuresKept(m.instructions)}</p> : null}
                    </div>
                  ))}
                  <p className="text-small text-text-muted">{t('money.invoicePay.manualNote', { number: inv.number })}</p>
                </section>
              ) : null}
            </form>
          )}
          {client && token && inv.status !== 'void' && !check ? <PdfButton client={client} token={token} number={inv.number} paid={inv.amountPaid.amountMicros > 0} /> : null}
        </div>
      )}
    </VisitorPage>
  );
}

function Files({ client, token, files }: { client: VisitorClient; token: string; files: PageInvoice['attachments'] }) {
  const { t } = useApp();
  const [failed, setFailed] = useState<string | null>(null);
  const open = (fileId: string) => {
    setFailed(null);
    void openFile(client, token, fileId).catch((caught: unknown) => setFailed(errorOf(caught).message));
  };
  return (
    <section className="flex flex-col gap-1" aria-label={t('money.invoicePay.files')} data-testid="invoice-pay-files">
      <h2 className="text-body-medium text-text">{t('money.invoicePay.files')}</h2>
      <ul className="flex flex-col">
        {files.map((f) => (
          <li key={f.fileId}>
            <button type="button" className="flex min-h-control w-full min-w-0 items-center gap-2 text-start text-body text-text-accent hover:underline" onClick={() => open(f.fileId)} data-testid="invoice-pay-file">
              <Icon icon={Paperclip} size="sm" className="shrink-0" />
              <span className="wrap-anywhere">{f.name}</span>
            </button>
          </li>
        ))}
      </ul>
      {failed ? <Notice tone="danger" title={t('money.invoicePay.fileFailed')} description={failed} /> : null}
    </section>
  );
}

function PdfButton({ client, token, number, paid }: { client: VisitorClient; token: string; number: string; paid: boolean }) {
  const { t } = useApp();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const download = async () => {
    setBusy(true);
    setFailed(null);
    try {
      const got = await client.call('payments.invoice-pages.pdf', { token });
      downloadPdf(got.pdfBase64, paid ? t('money.invoicePay.receiptFile', { number }) : t('money.invoicePay.title', { number }));
    } catch (caught) {
      setFailed(caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setBusy(false);
  };
  return (
    <div className="flex flex-col gap-2">
      <Button variant="secondary" className="self-start" disabled={busy} onClick={() => void download()} data-testid={paid ? 'invoice-pay-receipt' : 'invoice-pay-pdf'}>
        <Icon icon={Download} size="sm" />
        {paid ? t('money.invoicePay.downloadReceipt') : t('money.invoicePay.downloadInvoice')}
      </Button>
      {failed ? <Notice tone="danger" title={t('money.invoicePay.downloadFailed')} description={failed} /> : null}
    </div>
  );
}

function PaidNow({ made, invoice, settled, onPayNext }: { made: Made; invoice: PageInvoice; settled: boolean; onPayNext: () => void }) {
  const { t } = useApp();
  const money = useMoney();
  const amount = money(made.amount);
  const paid = made.tip.amountMicros > 0 ? t('money.invoicePay.paidWithTip', { amount, tip: money(made.tip) }) : t('money.invoicePay.paidAmount', { amount });
  const next = !settled && invoice.dueNow.amountMicros > 0 ? invoice.dueNow : null;
  return (
    <div className="flex flex-col gap-3" data-testid="invoice-pay-done">
      <Notice
        tone="success"
        title={made.processing ? t('money.invoicePay.processingTitle') : t('money.invoicePay.paidTitle')}
        description={made.processing ? t('money.invoicePay.processingAmount', { amount }) : paid}
      />
      {made.fee.amountMicros > 0 ? (
        <p className="text-body text-text-muted" data-testid="invoice-pay-done-fee">
          {t('money.invoicePay.paidFee', { fee: money(made.fee) })}
        </p>
      ) : null}
      {next === null ? (
        made.processing ? (
          <p className="text-body text-text-muted" data-testid="invoice-pay-in-full">
            {t('money.invoicePay.nothingElse')}
          </p>
        ) : null
      ) : (
        <Button variant="secondary" className="self-start" onClick={onPayNext} data-testid="invoice-pay-next">
          {invoice.paymentSchedule
            ? t('money.invoicePay.payNextPart', { amount: money(next) })
            : t('money.invoicePay.payRest', { amount: money(next) })}
        </Button>
      )}
    </div>
  );
}
