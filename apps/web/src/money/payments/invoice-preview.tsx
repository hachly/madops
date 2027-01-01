// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice, Skeleton } from '@mados/ui';
import { Fragment } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, useLocalDate, useMoney, type Money } from '../common.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useBusiness, useSubAccountCurrency } from './commerce-data.ts';
import { useTaxRows } from './invoice-terms.tsx';
import { OptionalMark, useLinePricing, type LineDraft } from './lines-editor.tsx';
import { taxIncluded } from './types.ts';

export { useBusiness };

export function useDocumentCurrency(saved?: string | null): { currency: string | null; error: ToolCallError | null; retry: () => void } {
  const place = useSubAccountCurrency();
  return saved ? { currency: saved, error: null, retry: place.retry } : place;
}

export function CurrencyWait({ error, retry }: { error: ToolCallError | null; retry: () => void }) {
  const { t } = useApp();
  return error ? (
    <div className="p-6">
      <Notice tone="danger" title={t('money.readError')} description={error.message} action={<Button size="sm" onClick={retry}>{t('records.retry')}</Button>} data-testid="currency-unread" />
    </div>
  ) : (
    <div className="flex flex-col gap-3 p-6" aria-busy="true">
      <Skeleton className="h-8 w-64" />
      <Skeleton className="h-64 w-full" />
    </div>
  );
}

export interface SavedAmounts {
  paid: Money;
  refunded: Money;
  due: Money;
}

export interface InvoicePreviewProps {
  subAccountId: string;
  number: string | null;
  contactId: string | null;
  company?: readonly string[];
  issuedOn: string;
  dueOn: string;
  lines: readonly LineDraft[];
  currency: string;
  tax: Money | null;
  taxes?: Parameters<ReturnType<typeof useTaxRows>>[0] | null;
  amounts?: SavedAmounts | null;
  kind?: 'invoice' | 'estimate';
  title?: string | null;
  name?: string | null;
  discount?: Money | null;
  total?: Money | null;
  from?: boolean;
  deposit?: string | null;
  restDue?: string | null;
  parts?: readonly { deposit?: boolean; dueOn: string; amount: Money | null; status: 'paid' | 'partly-paid' | 'due' | 'overdue' | 'upcoming' | null }[] | null;
  terms?: string | null;
  tips?: boolean;
}

export function InvoicePreview({ subAccountId, number, contactId, company = [], issuedOn, dueOn, lines, currency, tax, taxes = null, amounts = null, kind = 'invoice', title = null, name = null, discount = null, total: given = null, from = false, deposit = null, restDue = null, parts = null, terms = null, tips = false }: InvoicePreviewProps) {
  const estimate = kind === 'estimate';
  const { t } = useApp();
  const money = useMoney();
  const localDate = useLocalDate();
  const business = useBusiness(subAccountId);
  const invoicing = useToolQuery('payments.settings.get', {}).data?.invoicing;
  const taxNumber = invoicing?.business.taxNumber;
  const address = invoicing?.business.address?.split('\n') ?? business.address;
  const { unitOf, totalOf, nameOf, sumOf } = useLinePricing(currency);
  const shown = lines.filter((l) => l.priceId !== null || l.description.trim() !== '' || l.unitMicros !== null);
  const subtotal = sumOf(shown);
  const total = given ? given.amountMicros : addMicros(subtotal, -(discount?.amountMicros ?? 0), tax?.amountMicros ?? 0);
  const included = tax !== null && taxIncluded(subtotal, discount?.amountMicros ?? 0, tax.amountMicros, total);
  const taxRows = useTaxRows();
  return (
    <article className="light mx-auto flex w-full max-w-200 flex-col gap-8 rounded-md border border-border bg-surface p-8 text-small text-text-secondary shadow-card" aria-label={t('money.invoice.preview')} data-testid="invoice-preview">
      <header className="border-b border-text pb-3 text-end">
        <p className="text-title-xl text-text">{title ?? invoicing?.invoices.title ?? t('money.invoice.previewTitle')}</p>
        {name ? (
          <p className="text-body text-text-secondary" data-testid="preview-name">
            {name}
          </p>
        ) : null}
      </header>
      <div className="flex flex-col items-end gap-0.5 text-end">
        <span className="text-body-medium text-text" data-testid="preview-business">
          {invoicing?.business.name ?? business.name}
        </span>
        {[...address, invoicing?.business.phone, invoicing?.business.website, taxNumber && `${t('money.invoiceSettings.taxNumber')}: ${taxNumber}`].filter((line) => line).map((line) => (
          <span key={line}><bdi>{line}</bdi></span>
        ))}
      </div>
      <dl className="grid grid-cols-3 gap-4">
        <div className="flex flex-col gap-0.5">
          <dt className="text-small-medium text-text">{t('money.invoice.previewTo')}</dt>
          <dd className="flex flex-col" data-testid="preview-to">
            {company.map((line) => (
              <span key={line}><bdi>{line}</bdi></span>
            ))}
            {contactId ? <ContactName id={contactId} /> : '—'}
          </dd>
        </div>
        <div className="flex flex-col gap-0.5">
          <dt className="text-small-medium text-text">{estimate ? t('money.estimate.number') : t('money.invoice.number')}</dt>
          <dd className="font-mono text-mono" data-testid="preview-number">
            {number ?? t('money.invoice.previewDraft')}
          </dd>
        </div>
        <div className="flex flex-col gap-2">
          <div className="flex flex-col gap-0.5">
            <dt className="text-small-medium text-text">{t('money.invoice.issuedOn')}</dt>
            <dd>{localDate(issuedOn)}</dd>
          </div>
          <div className="flex flex-col gap-0.5">
            <dt className="text-small-medium text-text">{estimate ? t('money.estimate.expiresOn') : t('money.invoice.dueOn')}</dt>
            <dd data-testid="preview-due">{localDate(dueOn)}</dd>
          </div>
        </div>
      </dl>
      <table className="w-full border-collapse">
        <thead>
          <tr className="border-b-2 border-accent text-start text-caption-medium text-text">
            <th className="py-2 text-start font-medium">{t('money.lines.item')}</th>
            <th className="py-2 text-end font-medium">{t('money.lines.unit')}</th>
            <th className="py-2 ps-3 text-end font-medium">{t('money.lines.quantity')}</th>
            <th className="py-2 ps-3 text-end font-medium">{t('money.lines.total')}</th>
          </tr>
        </thead>
        <tbody data-testid="preview-lines">
          {shown.length === 0 ? (
            <tr>
              <td colSpan={4} className="py-3 text-text-muted">
                {t('money.invoice.previewNoLines')}
              </td>
            </tr>
          ) : null}
          {shown.map((l) => {
            const unit = unitOf(l);
            return (
              <tr key={l.key} className={`border-b border-border align-top ${l.chosen === false ? 'text-text-muted' : 'text-text'}`}>
                <td className="py-2 pe-3">
                  {nameOf(l) || '—'}
                  <OptionalMark line={l} className="block text-caption text-text-muted" />
                </td>
                <td className="py-2 text-end font-mono text-mono text-text-secondary">{unit ? money(unit) : '—'}</td>
                <td className="py-2 ps-3 text-end font-mono text-mono text-text-secondary">{l.quantity}</td>
                <td className="py-2 ps-3 text-end font-mono text-mono">{money({ amountMicros: totalOf(l), currency })}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <dl className="ms-auto grid w-full max-w-72 grid-cols-2 gap-y-2">
        {from ? null : (
          <>
            <dt>{t('money.lines.subtotal')}</dt>
            <dd className="text-end font-mono text-mono">{money({ amountMicros: subtotal, currency })}</dd>
          </>
        )}
        {discount ? (
          <>
            <dt>{t('money.invoice.discount')}</dt>
            <dd className="text-end font-mono text-mono" data-testid="preview-discount">
              −{money(discount)}
            </dd>
          </>
        ) : null}
        {from ? null : taxes ? (
          taxRows(taxes, included).map((row) => (
            <Fragment key={row.label}>
              <dt>{row.label}</dt>
              <dd className="text-end font-mono text-mono" data-testid="preview-tax">
                {money(row.amount)}
              </dd>
            </Fragment>
          ))
        ) : (
          <>
            <dt>{t(included ? 'money.invoice.includesTax' : 'money.invoice.tax')}</dt>
            <dd className="text-end">{tax ? <span className="font-mono text-mono">{money(tax)}</span> : <span className="text-text-muted">{t('money.invoice.previewTaxLater')}</span>}</dd>
          </>
        )}
        {amounts || discount ? (
          <>
            <dt className="border-t border-border pt-2">{t('money.invoice.total')}</dt>
            <dd className="border-t border-border pt-2 text-end font-mono text-mono">{money({ amountMicros: total, currency })}</dd>
          </>
        ) : null}
        {amounts ? (
          <>
            <dt>{t('money.invoice.paid')}</dt>
            <dd className="text-end font-mono text-mono" data-testid="preview-paid">
              {money(amounts.paid)}
            </dd>
            {amounts.refunded.amountMicros > 0 ? (
              <>
                <dt>{t('money.invoice.refunded')}</dt>
                <dd className="text-end font-mono text-mono" data-testid="preview-refunded">
                  {money(amounts.refunded)}
                </dd>
              </>
            ) : null}
          </>
        ) : null}
        <dt className="border-t border-border pt-2 text-body-strong text-text">{estimate ? t('money.estimate.totalIn', { currency }) : t('money.invoice.amountDueIn', { currency })}</dt>
        <dd className="border-t border-border pt-2 text-end font-mono text-body-strong text-text" data-testid="preview-total">
          {from ? t('money.estimate.from', { amount: money({ amountMicros: total, currency }) }) : money(amounts ? amounts.due : { amountMicros: total, currency })}
        </dd>
        {deposit ? (
          <>
            <dt>{t('money.estimate.deposit')}</dt>
            <dd className="text-end font-mono text-mono" data-testid="preview-deposit">
              {deposit}
            </dd>
          </>
        ) : null}
        {restDue ? (
          <>
            <dt>{t('money.estimate.restDue')}</dt>
            <dd className="text-end" data-testid="preview-rest-due">
              {restDue}
            </dd>
          </>
        ) : null}
      </dl>
      {parts && parts.length > 0 ? (
        <section className="flex flex-col gap-2" data-testid="preview-schedule">
          <p className="text-small-medium text-text">{t('money.terms.schedule')}</p>
          <table className="w-full border-collapse">
            <tbody>
              {parts.map((p, i) => (
                <tr key={`${p.dueOn}-${i}`} className="border-b border-border">
                  <td className="py-1.5 text-text">{p.deposit ? t('money.terms.deposit') : t('money.terms.partN', { n: i + 1 })}</td>
                  <td className="py-1.5">{localDate(p.dueOn)}</td>
                  <td className="py-1.5">{p.status ? t(`money.terms.partStatus.${p.status}` as MessageKey) : null}</td>
                  <td className="py-1.5 text-end font-mono text-mono text-text">{p.amount ? money(p.amount) : t('money.invoice.theRest')}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      ) : null}
      {tips ? <p data-testid="preview-tips">{t('money.terms.tipsOnPage')}</p> : null}
      {terms ? (
        <section className="flex flex-col gap-1" data-testid="preview-terms">
          <p className="text-small-medium text-text">{t('money.invoice.terms')}</p>
          <p className="whitespace-pre-line">{terms}</p>
        </section>
      ) : null}
    </article>
  );
}
