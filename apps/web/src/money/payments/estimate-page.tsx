// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept } from '@mados/shared/text-direction';
import { share } from '@mados/shared/money';
import { Button, Label, Notice, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import { errorOf, useLocalDate, useMoney } from '../common.tsx';
import { lineGroups, pick, PickInput, stillToPick } from './priced-lines.tsx';
import { taxIncluded } from './types.ts';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';

type EstimatePage = ToolOutput<'payments.estimate-pages.get'>;
type Line = EstimatePage['estimate']['lines'][number];

const messageOf = (caught: unknown): string => (errorOf(caught).message);

export function EstimatePageScreen() {
  const { t } = useApp();
  const money = useMoney();
  const localDate = useLocalDate();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<EstimatePage | null>(null);
  const [failure, setFailure] = useState<ToolCallError | null>(null);
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [declining, setDeclining] = useState(false);
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [changed, setChanged] = useState(false);

  useEffect(() => {
    if (!token) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.estimate-pages.get', { token })).then((found) => {
      if (!live) return;
      if (found.error) setFailure(found.error);
      else {
        setClient(found.client);
        setPage(found.data);
        found.client.tell('payments.estimate-pages.view', { token });
      }
    });
    return () => {
      live = false;
    };
  }, [token]);

  const choose = (line: Line, on: boolean) =>
    setChosen((was) => pick(est?.lines ?? [], was, line, on));

  const respond = async (decision: 'accept' | 'decline') => {
    if (!client || !token || !est) return;
    setBusy(true);
    setError(null);
    setChanged(false);
    try {
      const why = reason.trim();
      await client.call(
        'payments.estimates.respond',
        decision === 'accept' ? { token, decision, version: est.version, optionalLineIds: [...chosen] } : { token, decision, ...(why ? { reason: why } : {}) },
      );
      const after = await client.call('payments.estimate-pages.get', { token });
      if (decision === 'accept' && after.estimate.deposit && after.payUrl) {
        window.location.assign(after.payUrl);
        return;
      }
      setPage(after);
      setDeclining(false);
    } catch (caught) {
      const again = caught instanceof ToolCallError && caught.fieldMessage('version') !== null ? await client.call('payments.estimate-pages.get', { token }).catch(() => null) : null;
      if (again) {
        const { lines } = again.estimate;
        setPage(again);
        setChosen((was) => lines.filter((l) => l.optional && was.has(l.id)).reduce((kept, line) => pick(lines, kept, line, true), new Set<string>()));
        setChanged(true);
      } else setError(messageOf(caught));
    }
    setBusy(false);
  };

  const est = page?.estimate;
  const open = est?.status === 'sent';
  const counts = (line: Line) => (open ? !line.optional || chosen.has(line.id) : line.chosen);
  const amountOf = (line: Line) => ({ amountMicros: line.unitAmount.amountMicros * line.quantity, currency: line.unitAmount.currency });
  const counted: Line[] = est ? est.lines.filter(counts) : [];
  const total = est ? (open ? { amountMicros: addMicros(...counted.map((l) => l.total.amountMicros)), currency: est.currency } : est.total) : null;
  const tax = est ? (open ? { amountMicros: addMicros(...counted.map((l) => l.tax.amountMicros)), currency: est.currency } : est.tax) : null;
  const subtotal = est ? { amountMicros: addMicros(...counted.map((l) => amountOf(l).amountMicros)), currency: est.currency } : null;

  const toPick = open && stillToPick(est.lines, chosen);
  const ready = counted.length > 0 && !toPick;
  const deposit = est?.deposit && total && (open || est.status === 'accepted') ? (est.deposit.amount ?? { amountMicros: share(total.amountMicros, est.deposit.bps ?? 0, 10_000, est.currency), currency: est.currency }) : null;
  const rest = total && deposit && deposit.amountMicros > 0 ? addMicros(total.amountMicros, -deposit.amountMicros) : 0;
  const groups = open
    ? lineGroups(est.lines).map((g) => ({ ...g, title: g.key === 'fixed' ? null : t(g.key === 'pickOne' ? 'money.estimatePage.pickOne' : 'money.estimatePage.extras') }))
    : [{ key: 'all', title: null, lines: est?.lines ?? [] }];

  const describe = (line: Line) => (line.quantity === 1 ? line.description : `${line.quantity} × ${line.description}`);

  return (
    <VisitorPage
      title={est ? (est.title ? t('money.estimatePage.titleNamed', { title: est.title, number: est.number }) : t('money.estimatePage.title', { number: est.number })) : t('money.estimatePage.heading')}
      width="lg"
      testId="estimate-page"
      theme={page?.theme}
      business={pageBusiness(page)}
    >
      {failure ? (
        failure.code === 'not_found' || failure.code === 'unauthenticated' ? (
          <Notice tone="danger" title={t('money.estimatePage.notFound')} description={t('money.estimatePage.notFoundDescription')} />
        ) : (
          <Notice tone="danger" title={t('money.estimatePage.loadFailed')} description={failure.message} />
        )
      ) : page === null || est === undefined || total === null || tax === null || subtotal === null ? (
        <p className="text-body text-text-muted">{t('money.estimatePage.loading')}</p>
      ) : (
        <>
          {open ? <p className="text-body text-text-muted">{t('money.estimatePage.from', { date: localDate(est.expiresOn) })}</p> : null}
          <div className="flex flex-col gap-4" data-testid="estimate-lines">
            {groups.map((group) => (
              <section key={group.key} className="flex flex-col gap-1" {...(group.title ? { 'aria-label': group.title } : {})} {...(group.key === 'pickOne' ? { role: 'radiogroup' } : {})}>
                {group.title ? <h2 className="text-body-medium text-text">{group.title}</h2> : null}
                <ul className="flex flex-col gap-1">
                  {group.lines.map((line) => {
                    const price = <span className="shrink-0">{money(amountOf(line))}</span>;
                    return (
                      <li key={line.id} className="text-body" data-testid="estimate-line">
                        {line.optional && open ? (
                          <label className="flex min-h-control cursor-pointer items-center justify-between gap-3 rounded-md border border-border px-3 py-2 text-text has-checked:border-accent has-checked:bg-accent-soft">
                            <span className="flex min-w-0 items-center gap-3">
                              <PickInput line={line} name="estimate-pick" className="size-4 shrink-0 accent-accent" checked={chosen.has(line.id)} disabled={busy} onPick={(on) => choose(line, on)} />
                              <bdi className="min-w-0">{describe(line)}</bdi>
                            </span>
                            {price}
                          </label>
                        ) : (
                          <span className={`flex items-start justify-between gap-3 ${counts(line) ? '' : 'text-text-muted'}`}>
                            <bdi className="min-w-0">{describe(line)}</bdi>
                            {price}
                          </span>
                        )}
                      </li>
                    );
                  })}
                </ul>
              </section>
            ))}
          </div>
          {ready || !open ? (
            <dl className="flex flex-col gap-1 border-t border-border pt-2 text-body" data-testid="estimate-totals">
              {tax.amountMicros > 0 ? (
                <>
                  <div className="flex justify-between text-text-muted">
                    <dt>{t('money.checkout.subtotal')}</dt>
                    <dd>{money(subtotal)}</dd>
                  </div>
                  <div className="flex justify-between text-text-muted">
                    <dt>{t(taxIncluded(subtotal.amountMicros, 0, tax.amountMicros, total.amountMicros) ? 'money.invoice.includesTax' : 'money.checkout.tax')}</dt>
                    <dd>{money(tax)}</dd>
                  </div>
                </>
              ) : null}
              <div className="flex justify-between font-medium">
                <dt>{t('money.checkout.total')}</dt>
                <dd>{money(total)}</dd>
              </div>
              {deposit && deposit.amountMicros > 0 ? (
                <div className="flex justify-between text-text-muted" data-testid="estimate-deposit">
                  <dt>{t('money.estimatePage.deposit')}</dt>
                  <dd>{money(deposit)}</dd>
                </div>
              ) : null}
              {rest > 0 && est.deposit?.restDueOn ? (
                <div className="flex justify-between text-text-muted" data-testid="estimate-rest">
                  <dt>{t('money.estimatePage.rest', { date: localDate(est.deposit.restDueOn) })}</dt>
                  <dd>{money({ amountMicros: rest, currency: est.currency })}</dd>
                </div>
              ) : null}
            </dl>
          ) : null}
          {est.terms ? (
            <section className="flex flex-col gap-1" aria-label={t('money.estimatePage.terms')} data-testid="estimate-terms">
              <h2 className="text-body-medium text-text">{t('money.estimatePage.terms')}</h2>
              <p className="whitespace-pre-line text-small text-text-secondary">{figuresKept(est.terms)}</p>
            </section>
          ) : null}
          {est.status === 'accepted' ? (
            <div className="flex flex-col gap-3">
              <Notice
                tone="success"
                title={t('money.estimatePage.accepted')}
                {...(est.answeredBy !== 'you' ? { description: t('money.estimatePage.acceptedOther') } : page.invoiceToFollow ? { description: t('money.estimatePage.invoiceToFollow') } : {})}
              />
              {page.payUrl ? (
                <Button variant="primary" asChild>
                  <a href={page.payUrl}>{t('money.estimatePage.payInvoice')}</a>
                </Button>
              ) : null}
            </div>
          ) : est.status === 'declined' ? (
            <Notice
              tone="info"
              title={t('money.estimatePage.declined')}
              {...(est.answeredBy !== 'you' ? { description: t('money.estimatePage.declinedOther') } : est.declineReason ? { description: t('money.estimatePage.yourReason', { reason: est.declineReason }) } : {})}
            />
          ) : est.status === 'withdrawn' ? (
            <Notice tone="warning" title={t('money.estimatePage.withdrawn', { business: page.business })} />
          ) : est.status === 'expired' ? (
            <Notice tone="warning" title={t('money.estimatePage.expired', { date: localDate(est.expiresOn) })} description={t('money.estimatePage.expiredDescription', { business: page.business })} />
          ) : open ? (
            <div className="flex flex-col gap-3">
              {changed ? <Notice tone="warning" title={t('money.estimatePage.changed')} data-testid="estimate-changed" /> : null}
              {error ? <Notice tone="danger" title={t('money.estimatePage.refused')} description={error} /> : null}
              {declining ? (
                <form
                  className="flex flex-col gap-3"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void respond('decline');
                  }}
                >
                  <div className="flex flex-col gap-1">
                    <Label htmlFor="estimate-reason">{t('money.estimatePage.reason')}</Label>
                    <Textarea id="estimate-reason" value={reason} maxLength={2000} onChange={(e) => setReason(e.target.value)} disabled={busy} />
                  </div>
                  <div className="flex flex-wrap justify-end gap-2">
                    <Button variant="ghost" onClick={() => setDeclining(false)} disabled={busy}>
                      {t('records.cancel')}
                    </Button>
                    <Button variant="danger" type="submit" disabled={busy}>
                      {t('money.estimatePage.declineConfirm')}
                    </Button>
                  </div>
                </form>
              ) : (
                <div className="flex flex-wrap justify-end gap-2">
                  <Button
                    onClick={() => {
                      setError(null);
                      setDeclining(true);
                    }}
                    disabled={busy}
                  >
                    {t('money.estimatePage.decline')}
                  </Button>
                  <Button variant="primary" onClick={() => void respond('accept')} disabled={busy || !ready} data-testid="estimate-accept">
                    {ready ? t(deposit ? 'money.estimatePage.acceptDeposit' : 'money.estimatePage.accept', { total: money(total) }) : t(toPick ? 'money.estimatePage.pickFirst' : 'money.estimatePage.chooseFirst')}
                  </Button>
                </div>
              )}
            </div>
          ) : null}
        </>
      )}
    </VisitorPage>
  );
}
