// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Label, Notice, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import { errorOf, useLocalDate, useMoney } from '../common.tsx';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';

type EstimatePage = ToolOutput<'payments.estimate-pages.get'>;
type Line = EstimatePage['estimate']['lines'][number];

const messageOf = (caught: unknown): string => (caught instanceof ToolCallError ? caught.message : caught instanceof Error ? caught.message : errorOf(caught).message);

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

  useEffect(() => {
    if (!token) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.estimate-pages.get', { token })).then((found) => {
      if (!live) return;
      if (found.error) setFailure(found.error);
      else {
        setClient(found.client);
        setPage(found.data);
        void found.client.call('payments.estimate-pages.view', { token }).catch(() => undefined);
      }
    });
    return () => {
      live = false;
    };
  }, [token]);

  const choose = (id: string, on: boolean) =>
    setChosen((was) => {
      const next = new Set(was);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });

  const respond = async (decision: 'accept' | 'decline') => {
    if (!client || !token) return;
    setBusy(true);
    setError(null);
    try {
      const why = reason.trim();
      await client.call(
        'payments.estimates.respond',
        decision === 'accept' ? { token, decision, optionalLineIds: [...chosen] } : { token, decision, ...(why ? { reason: why } : {}) },
      );
      setPage(await client.call('payments.estimate-pages.get', { token }));
      setDeclining(false);
    } catch (caught) {
      setError(messageOf(caught));
    }
    setBusy(false);
  };

  const est = page?.estimate;
  const open = est?.status === 'sent';
  const counted: Line[] = est && open ? est.lines.filter((l) => !l.optional || chosen.has(l.id)) : [];
  const total = est ? (open ? { amountMicros: addMicros(...counted.map((l) => l.total.amountMicros)), currency: est.currency } : est.total) : null;
  const tax = est ? (open ? { amountMicros: addMicros(...counted.map((l) => l.tax.amountMicros)), currency: est.currency } : est.tax) : null;
  const subtotal = total && tax ? { amountMicros: addMicros(total.amountMicros, -tax.amountMicros), currency: total.currency } : null;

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
          <ul className="flex flex-col gap-2" data-testid="estimate-lines">
            {est.lines.map((line) => {
              const counts = open ? !line.optional || chosen.has(line.id) : line.chosen;
              return (
                <li key={line.id} className="flex items-start justify-between gap-3 text-body" data-testid="estimate-line">
                  {line.optional && open ? (
                    <div className="flex min-w-0 items-start gap-2">
                      <Checkbox id={`estimate-line-${line.id}`} className="mt-0.5" checked={chosen.has(line.id)} disabled={busy} onCheckedChange={(v) => choose(line.id, v === true)} />
                      <label htmlFor={`estimate-line-${line.id}`} className="min-w-0 text-body text-text">
                        {describe(line)}
                      </label>
                    </div>
                  ) : (
                    <span className={counts ? 'min-w-0' : 'min-w-0 text-text-muted'}>{describe(line)}</span>
                  )}
                  <span className={counts ? 'shrink-0' : 'shrink-0 text-text-muted'}>{money(line.total)}</span>
                </li>
              );
            })}
          </ul>
          <dl className="flex flex-col gap-1 border-t border-border pt-2 text-body" data-testid="estimate-totals">
            {tax.amountMicros > 0 ? (
              <>
                <div className="flex justify-between text-text-muted">
                  <dt>{t('money.checkout.subtotal')}</dt>
                  <dd>{money(subtotal)}</dd>
                </div>
                <div className="flex justify-between text-text-muted">
                  <dt>{t('money.checkout.tax')}</dt>
                  <dd>{money(tax)}</dd>
                </div>
              </>
            ) : null}
            <div className="flex justify-between font-medium">
              <dt>{t('money.checkout.total')}</dt>
              <dd>{money(total)}</dd>
            </div>
          </dl>
          {est.terms ? (
            <section className="flex flex-col gap-1" aria-label={t('money.estimatePage.terms')} data-testid="estimate-terms">
              <h2 className="text-body-medium text-text">{t('money.estimatePage.terms')}</h2>
              <p className="whitespace-pre-line text-small text-text-secondary">{est.terms}</p>
            </section>
          ) : null}
          {est.status === 'accepted' ? (
            <div className="flex flex-col gap-3">
              <Notice
                tone="success"
                title={t('money.estimatePage.accepted')}
                {...(est.answeredBy === 'you' ? {} : { description: t('money.estimatePage.acceptedOther') })}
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
          ) : est.status === 'expired' ? (
            <Notice tone="warning" title={t('money.estimatePage.expired', { date: localDate(est.expiresOn) })} description={t('money.estimatePage.expiredDescription', { business: page.business })} />
          ) : open ? (
            <div className="flex flex-col gap-3">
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
                  <Button variant="primary" onClick={() => void respond('accept')} disabled={busy} data-testid="estimate-accept">
                    {t('money.estimatePage.accept', { total: money(total) })}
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
