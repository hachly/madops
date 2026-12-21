// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { share } from '@mados/shared/money';
import { Button, Icon, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Download } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { addMicros } from '../../i18n/format.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { errorOf, useLocalDate, useMoney, type Money } from '../common.tsx';
import { BankCheckFrame, bankCheckOver } from './bank-check.tsx';
import { payWords } from './checkout-theme.ts';
import { feeFor } from './processing-fee.ts';
import { downloadPdf } from './prose.ts';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';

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

export function InvoicePayScreen() {
  const { t } = useApp();
  const money = useMoney();
  const localDate = useLocalDate();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<InvoicePage | null>(null);
  const [missing, setMissing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [check, setCheck] = useState<string | null>(null);
  const [tip, setTip] = useState<number | null>(null);
  const [made, setMade] = useState<Made | null>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  useFieldsHeight(frame);
  const checkFrame = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    if (!token) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.invoice-pages.get', { token })).then((found) => {
      if (!live) return;
      if (found.error) setMissing(true);
      else {
        setClient(found.client);
        setPage(found.data);
        void found.client.call('payments.invoice-pages.view', { token }).catch(() => undefined);
      }
    });
    return () => {
      live = false;
    };
  }, [token]);

  const inv = page?.invoice;
  const paying = inv ? inv.dueNow : null;
  const tips = inv && paying ? tipChoices(inv.tips, paying.amountMicros, paying.currency) : [];
  const tipMicros = tip === null ? 0 : (tips[tip]?.micros ?? 0);
  const fee = paying ? feeFor(page?.processingFee, paying.amountMicros, paying.currency, 'card') : null;
  const charge = paying ? { amountMicros: addMicros(paying.amountMicros, tipMicros, fee?.amountMicros ?? 0), currency: paying.currency } : null;

  const pay = async () => {
    if (!client || !token) return;
    setBusy(true);
    setError(null);
    try {
      const paidBefore = page?.invoice.amountPaid.amountMicros ?? 0;
      const card = await tokenizeCard(frame.current, t('money.card.fieldsSilent'));
      const done = await client.call('payments.invoices.pay', { token, card, ...(tip === null ? {} : { tip }), ...(fee === null ? {} : { confirmFee: fee }) });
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
      }
      setPage(after);
    } catch (caught) {
      if (caught instanceof ToolCallError && caught.fieldMessage('confirmFee')) {
        const again = await client.call('payments.invoice-pages.get', { token }).catch(() => null);
        if (again) setPage(again);
      }
      setError(caught instanceof ToolCallError ? caught.message : caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setBusy(false);
  };

  const settled = inv ? inv.status === 'paid' || inv.status === 'processing' || inv.status === 'partly-refunded' || inv.amountDue.amountMicros <= 0 : false;
  return (
    <VisitorPage title={inv ? (inv.name ?? t('money.invoicePay.title', { number: inv.number })) : t('money.checkout.title')} testId="invoice-pay" theme={page?.theme} business={pageBusiness(page)}>
      {missing ? (
        <Notice tone="danger" title={t('money.invoicePay.notFound')} description={t('money.invoicePay.notFoundDescription')} />
      ) : page === null || inv === undefined ? (
        <p className="text-body text-text-muted">{t('money.checkout.loading')}</p>
      ) : (
        <div className="flex flex-col gap-3">
          <p className="text-body text-text-muted" data-testid="invoice-pay-from">
            {inv.name ? t('money.invoicePay.numberFrom', { number: inv.number, date: localDate(inv.dueOn) }) : t('money.invoicePay.from', { date: localDate(inv.dueOn) })}
          </p>
          <ul className="flex flex-col gap-1">
            {inv.lines.map((line) => (
              <li key={line.id} className="flex items-center justify-between text-body">
                <span>{line.quantity === 1 ? line.description : `${line.quantity} × ${line.description}`}</span>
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
            {inv.tax.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted">
                <dt>{t('money.checkout.tax')}</dt>
                <dd>{money(inv.tax)}</dd>
              </div>
            ) : null}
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
                    <span className="min-w-0 truncate">{t('money.invoicePay.part', { n: i + 1, date: localDate(part.dueOn) })}</span>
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
              <p className="whitespace-pre-line text-small text-text-secondary">{inv.terms}</p>
            </section>
          ) : null}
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
          ) : settled ? (
            <Notice
              tone="success"
              title={t('money.checkout.paid')}
              description={t(inv.status === 'processing' ? 'money.checkout.processing' : 'money.checkout.paidDescription')}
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
                  {tips.length > 0 && charge ? (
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
                  <iframe ref={frame} allow="payment" title={t('money.checkout.fields')} src={page.fieldsUrl} className="h-40 w-full rounded-sm border border-border" />
                  {fee ? (
                    <dl className="flex justify-between text-body text-text-muted" data-testid="invoice-pay-fee">
                      <dt>{t('money.fees.line')}</dt>
                      <dd>{money(fee)}</dd>
                    </dl>
                  ) : null}
                  {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
                  <Button variant="primary" type="submit" disabled={busy}>
                    {payWords(page?.theme, money(charge ?? inv.amountDue)) ?? t('money.checkout.pay', { total: money(charge ?? inv.amountDue) })}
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
                      {m.instructions ? <p className="whitespace-pre-line text-body text-text-secondary">{m.instructions}</p> : null}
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
