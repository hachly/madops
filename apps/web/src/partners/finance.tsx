// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays } from '@mados/shared/local-time';
import { Button, Card, Notice, Stat } from '@mados/ui';
import { useState } from 'react';
import { today } from '../i18n/format.ts';
import { useApp } from '../app-context.tsx';
import { useProgram } from './context.tsx';
import { PartnerSelect } from './agreements.tsx';
import { textField, Field, fields, Grid, line, Pick, Toggle } from './shared.tsx';
import { type Entry, previousMonthEnd, sum, paymentReview, commissionState, earned } from './model.ts';

export function ReviewBalances({ rows, currency }: { rows: Entry[]; currency: string }) {
  const { t } = useApp();
  const { money } = useProgram();
  const pending = rows.filter((e) => commissionState(e) === 'held');
  const rejected = rows.filter((e) => commissionState(e) === 'rejected');
  return (
    <>
      {pending.length > 0 && (
        <Stat
          label={t('partner.held')}
          value={money(
            sum(pending, (e) => e.commission),
            currency,
          )}
        />
      )}
      {rejected.length > 0 && (
        <Stat
          label={t('partner.rejected')}
          value={money(
            sum(rejected, (e) => e.commission),
            currency,
          )}
        />
      )}
    </>
  );
}

export function Transactions() {
  const { t } = useApp();
  const { admin, data, name, money, date } = useProgram();
  const [partner, setPartner] = useState('');
  const [month, setMonth] = useState('');
  const entries = data.ledger.filter((e) => (!partner || partner === e.partnerId) && (!month || e.occurredAt.startsWith(month)));
  const currencies = new Set(entries.map((e) => e.currency));
  const labels = { settled: t('partner.settled'), held: t('partner.held'), rejected: t('partner.rejected'), outstanding: t('partner.openBalance') };
  const customer = (e: Entry) =>
    data.referrals.find((r) => r.customerId === e.customerId)?.name || (e.tier === 2 ? t('partner.viaAffiliate') : admin ? e.customerId : '—');
  const statement = [
    { label: t('partner.date'), cell: (e: Entry) => date(e.occurredAt), show: true },
    { label: t('partner.partner'), cell: (e: Entry) => name(e.partnerId), show: admin },
    { label: t('partner.invoice'), cell: (e: Entry) => e.invoiceId, show: admin },
    { label: t('partner.customer'), cell: customer, show: true },
    { label: t('partner.tier'), cell: (e: Entry) => e.tier, show: entries.some((e) => e.tier === 2) },
    {
      label: t('partner.original'),
      cell: (e: Entry) => (e.sourceRevenue === null || e.sourceRevenue === undefined ? '' : money(e.sourceRevenue, e.sourceCurrency)),
      show: entries.some((e) => e.fxRate),
    },
    { label: t('partner.fx'), cell: (e: Entry) => e.fxRate ?? '', show: entries.some((e) => e.fxRate) },
    { label: t('partner.revenue'), cell: (e: Entry) => money(e.revenue, e.currency), show: true },
    { label: t('partner.commissions'), cell: (e: Entry) => money(e.commission, e.currency), show: true },
    { label: t('partner.reference'), cell: (e: Entry) => data.payouts.find((p) => p.id === e.payoutId)?.reference ?? '', show: admin },
  ].filter((c) => c.show);
  return (
    <>
      <div className={line}>
        {admin && <PartnerSelect value={partner} onChange={setPartner} optional />}
        <Field label={t('partner.month')} type="month" value={month} onChange={(e) => setMonth(e.target.value)} />
        {(month || partner) && (
          <Button
            className="self-end"
            onClick={() => {
              setMonth('');
              setPartner('');
            }}
          >
            {t('partner.reset')}
          </Button>
        )}
      </div>
      {[...currencies].map((currency) => {
        const rows = entries.filter((e) => e.currency === currency);
        const list = rows.filter(earned);
        return (
          <div className="grid grid-cols-2 gap-3 lg:grid-cols-4" key={currency}>
            <Stat
              label={t('partner.net')}
              value={money(
                sum(list, (e) => e.commission),
                currency,
              )}
            />
            {[
              { label: t('partner.direct'), rows: list.filter((e) => e.tier === 1 && e.commission > 0) },
              { label: t('partner.second'), rows: list.filter((e) => e.tier === 2 && e.commission > 0) },
              { label: t('partner.adjustments'), rows: list.filter((e) => e.commission < 0) },
            ]
              .filter((part, i) => i === 0 || part.rows.length > 0)
              .map((part) => (
                <Stat
                  key={part.label}
                  label={part.label}
                  value={money(
                    sum(part.rows, (e) => e.commission),
                    currency,
                  )}
                />
              ))}
            <ReviewBalances rows={rows} currency={currency} />
          </div>
        );
      })}
      <Grid
        title={t('partner.transactions')}
        download={'commissions-' + (month || 'all')}
        columns={statement.map((c) => c.label)}
        rows={entries.map((e) => ({
          key: e.id,
          cells: statement.map((c) => c.cell(e)),
          status: labels[commissionState(e)],
        }))}
      />
    </>
  );
}

function Settlement({ entries, through }: { entries: Entry[]; through: string }) {
  const { t } = useApp();
  const { data, money, name, save, busy } = useProgram();
  const [review, setReview] = useState('');
  const [reference, setReference] = useState('');
  const totals = paymentReview(entries);
  const selected = totals.get(review);
  const partner = data.partners.find((p) => p.accountId === selected?.partnerId);
  return (
    <>
      {[...totals.values()].some((batch) => batch.hasHolds) && (
        <Notice tone="warning" title={t('partner.heldPayment')} description={t('partner.heldExplanation')} />
      )}
      <Grid
        title={t('partner.settlement')}
        download={'payouts-' + through}
        columns={[t('partner.account'), t('partner.through'), t('partner.payable'), t('partner.held'), t('partner.rejected'), t('partner.payee')]}
        rows={[...totals].map(([key, p]) => ({
          key,
          cells: [
            name(p.partnerId),
            through,
            money(p.amount, p.currency),
            money(p.underReview, p.currency),
            money(p.denied, p.currency),
            data.partners.find((a) => a.accountId === p.partnerId)?.payoutDetails ?? '',
          ],
          status:
            p.amount > 0
              ? t('partner.ready')
              : p.amount < 0
                ? t('partner.carry')
                : p.hasHolds
                  ? t('partner.held')
                  : p.hasRejections
                    ? t('partner.rejected')
                    : t('partner.zero'),
          actions:
            p.amount > 0 && through ? (
              <Button
                size="sm"
                onClick={() => {
                  setReview(key);
                  setReference('');
                }}
              >
                {t('partner.reviewTransfer')}
              </Button>
            ) : null,
        }))}
      />
      {selected && selected.amount > 0 && through && (
        <Card title={name(selected.partnerId)}>
          <form
            className={fields}
            key={review + through + String(selected.amount)}
            onSubmit={(e) => {
              e.preventDefault();
              void save('pay', {
                partnerId: selected.partnerId,
                amount: selected.amount,
                currency: selected.currency,
                through,
                reference: reference.trim(),
              }).then((result) => {
                if (result) {
                  setReview('');
                  setReference('');
                }
              });
            }}
          >
            <div className="md:col-span-2">
              <Notice tone="warning" title={t('partner.manualOnly')} description={partner?.payoutDetails} />
            </div>
            <Stat label={t('partner.amount')} value={money(selected.amount, selected.currency)} />
            <Field required value={reference} label={t('partner.paymentRef')} onChange={(e) => setReference(e.target.value)} />
            <div className={line}>
              <Toggle required label={t('partner.confirmPaid')} />
            </div>
            <div className={line}>
              <Button disabled={busy || !reference.trim()} type="submit" variant="primary">
                {t('partner.record')}
              </Button>
              <Button onClick={() => setReview('')}>{t('partner.cancel')}</Button>
            </div>
          </form>
        </Card>
      )}
    </>
  );
}

export function Payouts() {
  const { t } = useApp();
  const { admin, data, allowed, account, save, money, name, date, busy } = useProgram();
  const [through, setThrough] = useState(previousMonthEnd);
  const due = data.ledger.filter((e) => !e.payoutId && through < today('UTC') && e.occurredAt.slice(0, 10) <= through);
  return (
    <>
      {admin && (
        <>
          <Field
            label={t('partner.through')}
            type="date"
            value={through}
            max={addDays(today('UTC'), -1)}
            className="max-w-60"
            required
            onChange={(e) => setThrough(e.target.value)}
          />
          <Settlement key={through} entries={due} through={through} />
        </>
      )}
      {!admin && allowed('payouts') && account?.status === 'active' && (
        <Card title={t('partner.payee')}>
          <form
            className={fields}
            onSubmit={(e) => {
              e.preventDefault();
              void save('payoutDetails', { details: new FormData(e.currentTarget).get('details') });
            }}
          >
            <Field label={t('partner.contact')} name="details" defaultValue={account.payoutDetails ?? ''} maxLength={200} required />
            <Button type="submit" className="self-end justify-self-start" disabled={busy} variant="primary">
              {t('partner.saveContact')}
            </Button>
          </form>
        </Card>
      )}
      {allowed('finance') && (
        <Grid
          title={t('partner.history')}
          download="payments"
          columns={[t('partner.paidOn'), ...(admin ? [t('partner.partner')] : []), t('partner.through'), t('partner.amount'), t('partner.reference')]}
          rows={data.payouts.map((p) => ({
            key: p.id,
            cells: [date(p.createdAt), ...(admin ? [name(p.partnerId)] : []), date(p.through + 'T12:00:00Z'), money(p.amount, p.currency), p.reference],
          }))}
        />
      )}
      {!admin && allowed('finance') && data.buyouts.length > 0 && <BuyoutHistory />}
    </>
  );
}

interface Quote {
  amount: number;
  currency: string;
  months: number;
  from?: string;
  through?: string;
  multiple: number;
  referrals: number;
}

export function Buyouts() {
  const { t } = useApp();
  const { data, save, money, busy } = useProgram();
  const [partnerId, setPartner] = useState('');
  const [offer, setOffer] = useState<Quote | null>(null);
  const p = data.partners.find((p) => p.accountId === partnerId);
  return (
    <>
      <Card title={t('partner.preview')}>
        <div className={fields}>
          <PickEligible
            partnerId={partnerId}
            onChange={(id) => {
              setPartner(id);
              setOffer(null);
            }}
            disabled={busy}
          />
          <Button
            className="self-end justify-self-start"
            disabled={!partnerId || busy}
            onClick={() => {
              void save<Quote>('quote', { partnerId }).then(setOffer);
            }}
          >
            {t('partner.calculate')}
          </Button>
          {p && <p className="text-small text-text-muted md:col-span-2">{t('partner.calculation', { multiple: p.terms.buyoutMultiple })}</p>}
        </div>
      </Card>
      {offer && p && (
        <Card title={p.name}>
          <form
            className={fields}
            key={partnerId + String(offer.amount)}
            onSubmit={(e) => {
              e.preventDefault();
              const reference = textField(new FormData(e.currentTarget), 'reference').trim();
              if (reference)
                void save('buyout', { partnerId, reference, amount: offer.amount }).then((v) => {
                  if (v) setOffer(null);
                });
            }}
          >
            <Stat label={t('partner.price')} value={money(offer.amount, offer.currency)} />
            <div>
              <p>{t('partner.buyoutReferrals', { count: offer.referrals })}</p>
              <p>
                {offer.months
                  ? t('partner.windowPreview', { months: offer.months, start: offer.from?.slice(0, 10) ?? '', end: offer.through?.slice(0, 10) ?? '' })
                  : t('partner.currentEquivalent')}
              </p>
            </div>
            {offer.amount > 0 && (
              <>
                <Field name="reference" label={t('partner.paymentRef')} required />
                <div className={line}>
                  <Toggle required label={t('partner.confirmBuyout')} />
                </div>
                <Button type="submit" variant="danger" className="justify-self-start" disabled={busy}>
                  {t('partner.recordBuyout')}
                </Button>
              </>
            )}
          </form>
        </Card>
      )}
      <BuyoutHistory />
    </>
  );
}

function BuyoutHistory() {
  const { data, name, date, money } = useProgram();
  const { t } = useApp();
  return (
    <Grid
      title={t('partner.buyouts')}
      download="buyouts"
      columns={[t('partner.paidOn'), t('partner.partner'), t('partner.amount'), t('partner.reference')]}
      rows={data.buyouts.map((b) => ({ key: b.id, cells: [date(b.createdAt), name(b.partnerId), money(b.amount, b.currency), b.reference] }))}
    />
  );
}

function PickEligible({ partnerId, onChange, disabled }: { partnerId: string; onChange: (id: string) => void; disabled: boolean }) {
  const { data } = useProgram();
  const { t } = useApp();
  return (
    <Pick label={t('partner.partner')} value={partnerId} disabled={disabled} onChange={(e) => onChange(e.target.value)}>
      <option value="">{t('partner.selectPartner')}</option>
      {data.partners
        .filter((p) => p.terms.buyoutMultiple > 0)
        .map((p) => (
          <option key={p.accountId} value={p.accountId}>
            {p.name}
          </option>
        ))}
    </Pick>
  );
}
