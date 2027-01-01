// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice, Tabs, TabsList, TabsTrigger, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useMemo, useRef, useState } from 'react';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { errorOf, useLocalDate, useMoney } from '../common.tsx';
import { PdfView } from '../pdf-view.tsx';
import { BankCheckFrame, bankCheckOver, CardFieldsFrame } from './bank-check.tsx';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';
import { filledBefore, keepFilled, NOTHING_FILLED, type Filled } from './document-kept.ts';
import { DeclineForm, ProseSigning, SignedNotice, stillToSign } from './document-signing.tsx';
import { pick, PricedLines, PricedTotals, stillToPick, withChosen } from './priced-lines.tsx';
import { SignaturePad } from './signature-pad.tsx';
import { downloadPdf } from './prose.ts';

type SignerPage = ToolOutput<'payments.documents.open'>;
type Signature = ToolInput<'payments.documents.sign'>['signature'];

type Outcome = { kind: 'signed'; payment: 'none' | 'paid' | 'processing' } | { kind: 'declined' };

const messageOf = (caught: unknown): string => (errorOf(caught).message);

export function DocumentSignScreen() {
  const { t } = useApp();
  const localDate = useLocalDate();
  const money = useMoney();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<SignerPage | null>(null);
  const [failure, setFailure] = useState<ToolCallError | null>(null);
  const [mode, setMode] = useState<Signature['kind']>('typed');
  const [filled, setFilled] = useState<Filled>(NOTHING_FILLED);
  const [drawn, setDrawn] = useState<string | null>(null);
  const [declining, setDeclining] = useState(false);
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [check, setCheck] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  useFieldsHeight(frame);
  const checkFrame = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    if (!token) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.documents.open', { token })).then((found) => {
      if (!live) return;
      if (found.error) setFailure(found.error);
      else {
        setClient(found.client);
        setPage(found.data);
        setFilled(filledBefore(found.data));
      }
    });
    return () => {
      live = false;
    };
  }, [token]);

  const business = page?.business ?? '';
  useEffect(() => {
    if (business) document.title = business;
  }, [business]);

  const fill = (part: Partial<Filled>) => {
    if (!page) return;
    const next = { ...filled, ...part };
    setFilled(next);
    keepFilled(page, next);
  };

  const prose = page !== null && page.content !== null;
  const typed = filled.signature?.kind === 'typed' ? filled.signature.value : '';
  const signature: Signature | null = prose ? filled.signature : mode === 'typed' ? (typed.trim() ? { kind: 'typed', value: typed.trim() } : null) : drawn ? { kind: 'drawn', value: drawn } : null;
  const chosen = useMemo(() => new Set(filled.chosen), [filled.chosen]);
  const chooses = page?.you.chooses === true;
  const offered = page?.priced?.lines ?? [];
  const priced = page?.priced && chooses ? withChosen(page.priced, chosen) : (page?.priced ?? null);
  const mustPick = chooses && (stillToPick(offered, chosen) || (page.document.payment !== 'none' && priced?.lines.length === 0));
  const charge = page?.charge && chooses && priced ? { ...page.charge, amountMicros: priced.totals.total.amountMicros } : (page?.charge ?? null);

  const sign = async (paying = false) => {
    const mark: Signature | null = paying ? { kind: 'typed', value: '-' } : signature;
    if (!client || !token || !page || !mark) return;
    setBusy(true);
    setError(null);
    try {
      const card = page.fieldsUrl ? await tokenizeCard(frame.current, t('money.card.fieldsSilent')) : undefined;
      const done = await client.call('payments.documents.sign', {
        token,
        signature: mark,
        ...(prose && !paying ? { values: filled.values, ...(filled.initials ? { initials: filled.initials } : {}) } : {}),
        ...(chooses ? { optionalLineIds: filled.chosen } : {}),
        ...(card === undefined ? {} : { card, ...(charge ? { confirmAmount: charge } : {}) }),
      });
      keepFilled(page, null);
      setPage((was) => (was ? { ...was, priced, charge, you: done.you, payUrl: done.payUrl, paid: done.paid, document: { ...was.document, status: done.status, invoiceId: done.invoiceId, recipients: done.recipients, business: done.business } } : was));
      const paid = done.payment;
      if (paid?.payment?.check) {
        setCheck(paid.payment.check.url);
        const over = await bankCheckOver(checkFrame);
        setCheck(null);
        if (over.ok) setOutcome({ kind: 'signed', payment: 'processing' });
        else setError(over.message ?? t('money.check.failed'));
      } else if (paid && !paid.paid && paid.payment?.status !== 'processing') {
        setError(paid.reason ?? t('money.checkout.refused'));
      } else {
        setOutcome({ kind: 'signed', payment: paid === null ? 'none' : paid.paid ? 'paid' : 'processing' });
        window.scrollTo({ top: 0 });
      }
    } catch (caught) {
      if (caught instanceof ToolCallError && caught.fieldMessage('confirmAmount') !== null) {
        const again = await client.call('payments.documents.open', { token }).catch(() => null);
        if (again) setPage({ ...again, fieldsUrl: again.fieldsUrl === null ? null : page.fieldsUrl });
      }
      setError(messageOf(caught));
    }
    setBusy(false);
  };

  const downloadSigned = async () => {
    if (!client || !token || busy) return;
    setBusy(true);
    setError(null);
    try {
      for (let tries = 0; tries < 5; tries += 1) {
        if (tries > 0) await new Promise((after) => setTimeout(after, 1500));
        const fresh = await client.call('payments.documents.open', { token });
        if (fresh.document.status !== 'completed' || !fresh.pdfBase64) continue;
        setPage(fresh);
        downloadPdf(fresh.pdfBase64, fresh.document.title);
        setBusy(false);
        return;
      }
      setError(t('money.documentSign.signedNotReady'));
    } catch (caught) {
      setError(messageOf(caught));
    }
    setBusy(false);
  };

  const decline = async (given?: string) => {
    const why = (given ?? reason).trim();
    if (!client || !token || !why) return;
    setBusy(true);
    setError(null);
    try {
      await client.call('payments.documents.decline', { token, reason: why });
      if (page) keepFilled(page, null);
      setOutcome({ kind: 'declined' });
      setDeclining(false);
    } catch (caught) {
      setError(messageOf(caught));
    }
    setBusy(false);
  };

  const doc = page?.document;
  const you = page?.you;
  const fieldsUrl = page?.fieldsUrl ?? null;
  const amount = charge ? money(charge) : '';
  const approver = you?.role === 'approver';
  const active = page !== null && doc !== undefined && page.closed === null && doc.status !== 'completed' && doc.status !== 'declined' && you?.role !== 'viewer';
  const canSign = active && you !== undefined && you.status !== 'signed' && you.status !== 'declined' && you.yourTurn;
  const canPay = active && you?.status === 'signed' && fieldsUrl !== null;
  const showForm = outcome === null && check === null && (canSign || canPay);

  const told = (key: 'signedDescription' | 'processingDescription') => t(you?.emailed ? `money.documentSign.${key}` : `money.documentSign.${key}Link`);
  const signedNow = (payment: 'none' | 'paid' | 'processing') => told(payment === 'processing' ? 'processingDescription' : 'signedDescription');
  const paid = page?.paid ? t('money.documentSign.paid', { amount: money(page.paid) }) : null;
  const withPaid = (words?: string) =>
    paid === null ? (
      words
    ) : (
      <>
        <span className="block text-text" data-testid="document-paid">
          {paid}
        </span>
        {words}
      </>
    );

  const standing = () => {
    if (!page || !doc || !you) return null;
    if (outcome?.kind === 'declined') return <Notice tone="info" title={t('money.documentSign.declined')} />;
    if (outcome?.kind === 'signed')
      return (
        <Notice
          tone="success"
          title={t(approver ? 'money.documentSign.approved' : 'money.documentSign.signed')}
          description={withPaid(signedNow(outcome.payment))}
        />
      );
    if (doc.status === 'completed')
      return (
        <div className="flex flex-col gap-3">
          <Notice tone="success" title={t('money.documentSign.completed')} description={withPaid()} />
          {page.payUrl ? (
            <div className="flex flex-wrap items-center justify-end gap-2">
              <Button variant="primary" asChild>
                <a href={page.payUrl}>{t('money.documentSign.payInvoice')}</a>
              </Button>
            </div>
          ) : null}
        </div>
      );
    if (you.status === 'declined') return <Notice tone="info" title={t('money.documentSign.declined')} />;
    if (doc.status === 'declined') return <Notice tone="info" title={t('money.documentSign.declined')} description={t('money.documentSign.declinedOther')} />;
    if (doc.status === 'withdrawn') return <Notice tone="warning" title={t('money.documentSign.withdrawn', { business: page.business })} {...(doc.withdrawReason ? { description: doc.withdrawReason } : {})} />;
    if (doc.status === 'expired') return <Notice tone="warning" title={t('money.documentSign.expired', { date: localDate(doc.expiresOn) })} />;
    if (doc.status === 'draft') return <Notice tone="info" title={t('money.documentSign.notSent')} />;
    if (page.closed !== null) return <Notice tone="warning" title={page.closed} />;
    if (you.role === 'viewer') return <Notice tone="info" title={t('money.documentSign.viewer')} />;
    if (canPay) return <Notice tone="warning" title={t('money.documentSign.awaitingPayment')} description={t('money.documentSign.payAgain')} />;
    if (you.status === 'signed') return <Notice tone="success" title={t(approver ? 'money.documentSign.approved' : 'money.documentSign.signed')} description={withPaid(told('signedDescription'))} />;
    if (!you.yourTurn) return <Notice tone="info" title={t('money.documentSign.notYourTurn')} />;
    return null;
  };

  const submitLabel = canSign
    ? t(fieldsUrl ? (approver ? 'money.documentSign.approveAndPay' : 'money.documentSign.signAndPay') : approver ? 'money.documentSign.approve' : 'money.documentSign.sign', { amount })
    : t('money.documentSign.pay', { amount });
  const payment = fieldsUrl ? (
    <section className="flex flex-col gap-2" aria-labelledby="document-payment">
      <h3 id="document-payment" className="text-body-medium text-text">
        {t('money.documentSign.payment')}
      </h3>
      {mustPick ? null : (
        <p className="text-body text-text" data-testid="document-charge">
          {t(canSign ? 'money.documentSign.paymentDescription' : 'money.documentSign.paymentNow', { amount })}
        </p>
      )}
      <CardFieldsFrame url={fieldsUrl} title={t('money.checkout.fields')} frame={frame} />
    </section>
  ) : null;

  if (page !== null && doc !== undefined && you !== undefined && page.content !== null && failure === null) {
    const signedTitle = t(approver ? 'money.documentSign.approved' : 'money.documentSign.signed');
    const waiting = stillToSign(doc, you, t);
    const signedCopy = outcome?.kind === 'signed' && outcome.payment !== 'processing' && waiting.length === 0 ? () => void downloadSigned() : null;
    const download = () => {
      if (doc.status === 'completed' || you.status === 'signed') return null;
      return page.pdfBase64 ? () => downloadPdf(page.pdfBase64 ?? '', doc.title) : null;
    };
    const done = () => {
      if (outcome?.kind === 'signed') {
        const description =
          doc.status === 'completed' || waiting.length === 0
            ? t(you.emailed ? 'money.signing.everyoneSigned' : 'money.signing.everyoneSignedHere')
            : signedNow(outcome.payment);
        return <SignedNotice title={signedTitle} description={withPaid(description)} waiting={waiting} pdf={doc.status === 'completed' ? page.pdfBase64 : null} name={doc.title} onDownload={signedCopy} busy={busy} />;
      }
      if (doc.status === 'completed')
        return (
          <SignedNotice title={t('money.documentSign.completed')} description={withPaid()} waiting={[]} pdf={page.pdfBase64} name={doc.title}>
            {page.payUrl ? (
              <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border pt-4">
                <Button variant="primary" className="min-h-11 md:min-h-0" asChild>
                  <a href={page.payUrl}>{t('money.documentSign.payInvoice')}</a>
                </Button>
              </div>
            ) : null}
          </SignedNotice>
        );
      if (you.status === 'signed' && !canPay && doc.status !== 'declined' && doc.status !== 'withdrawn' && doc.status !== 'expired')
        return <SignedNotice title={signedTitle} description={withPaid(told('signedDescription'))} waiting={waiting} pdf={null} name={doc.title} />;
      return standing();
    };
    return (
      <main className="min-h-screen bg-bg" data-testid="document-sign">
        <ProseSigning
          page={page}
          filled={filled}
          onFill={fill}
          mustPick={mustPick}
          canSign={canSign && outcome === null && !declining && check === null}
          busy={busy}
          error={error}
          payment={payment}
          onDownload={download()}
          onSign={() => void sign()}
          onDecline={() => {
            setError(null);
            setDeclining(true);
          }}
          notices={
            <>
              {done()}
              {check ? (
                <div className="flex flex-col gap-3">
                  <Notice tone="info" title={t('money.check.title')} />
                  <BankCheckFrame url={check} title={t('money.check.title')} frame={checkFrame} />
                </div>
              ) : null}
              {error && outcome !== null ? <Notice tone="danger" title={error} /> : null}
              {canPay && outcome === null ? (
                <form
                  className="flex flex-col gap-3 rounded-sm border border-border bg-surface p-4"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void sign(true);
                  }}
                >
                  {payment}
                  {error ? <Notice tone="danger" title={t('money.documentSign.refused')} description={error} /> : null}
                  <Button variant="primary" type="submit" disabled={busy} className="min-h-11 self-end md:min-h-0" data-testid="document-pay-submit">
                    {t('money.documentSign.pay', { amount })}
                  </Button>
                </form>
              ) : null}
              {declining && canSign ? <DeclineForm busy={busy} error={error} onCancel={() => setDeclining(false)} onDecline={(why) => void decline(why)} /> : null}
            </>
          }
        />
      </main>
    );
  }

  return (
    <VisitorPage title={doc ? doc.title : t('money.documentSign.heading')} width="3xl" testId="document-sign" theme={page?.theme} business={pageBusiness(page)}>
      <div className="flex flex-col gap-4">
        {failure ? (
          failure.code === 'not_found' || failure.code === 'unauthenticated' ? (
            <Notice tone="danger" title={t('money.documentSign.notFound')} description={t('money.documentSign.notFoundDescription')} />
          ) : (
            <Notice tone="danger" title={t('money.documentSign.loadFailed')} description={failure.message} />
          )
        ) : page === null || doc === undefined ? (
          <p className="text-body text-text-muted">{t('money.documentSign.loading')}</p>
        ) : (
          <>
            {standing()}
            {page.pdfBase64 ? <PdfView base64={page.pdfBase64} label={doc.title} /> : <Notice tone="info" title={t('money.documentSign.noPdf')} />}
            {check ? (
              <div className="flex flex-col gap-3">
                <Notice tone="info" title={t('money.check.title')} />
                <BankCheckFrame url={check} title={t('money.check.title')} frame={checkFrame} />
              </div>
            ) : null}
            {showForm && declining ? (
              <form
                className="flex flex-col gap-3 border-t border-border pt-4"
                onSubmit={(e) => {
                  e.preventDefault();
                  void decline();
                }}
              >
                <div className="flex flex-col gap-1">
                  <Label htmlFor="document-reason">{t('money.documentSign.reason')}</Label>
                  <Textarea id="document-reason" value={reason} maxLength={2000} required onChange={(e) => setReason(e.target.value)} disabled={busy} />
                </div>
                {error ? <Notice tone="danger" title={t('money.documentSign.refused')} description={error} /> : null}
                <div className="flex flex-wrap justify-end gap-2">
                  <Button variant="ghost" onClick={() => setDeclining(false)} disabled={busy}>
                    {t('records.cancel')}
                  </Button>
                  <Button variant="danger" type="submit" disabled={busy || !reason.trim()} data-testid="document-decline-confirm">
                    {t('money.documentSign.declineConfirm')}
                  </Button>
                </div>
              </form>
            ) : showForm ? (
              <form
                className="flex flex-col gap-4 border-t border-border pt-4"
                onSubmit={(e) => {
                  e.preventDefault();
                  void sign();
                }}
              >
                {canSign && chooses && page.priced && priced ? (
                  <div>
                    <PricedLines priced={page.priced} chosen={chosen} onPick={(line, on) => fill({ chosen: [...pick(offered, chosen, line, on)] })} />
                    {priced.lines.length > 0 ? <PricedTotals totals={priced.totals} /> : null}
                  </div>
                ) : null}
                {canSign || signature === null ? (
                  <section className="flex flex-col gap-2" aria-labelledby="document-signature">
                    <h3 id="document-signature" className="text-body-medium text-text">
                      {t('money.documentSign.yourSignature')}
                    </h3>
                    <Tabs value={mode} onValueChange={(v) => setMode(v === 'drawn' ? 'drawn' : 'typed')}>
                      <TabsList aria-label={t('money.documentSign.yourSignature')}>
                        <TabsTrigger value="typed">{t('money.documentSign.type')}</TabsTrigger>
                        <TabsTrigger value="drawn">{t('money.documentSign.draw')}</TabsTrigger>
                      </TabsList>
                    </Tabs>
                    {mode === 'typed' ? (
                      <div className="flex flex-col gap-1">
                        <Label htmlFor="document-typed">{t('money.documentSign.typedLabel')}</Label>
                        <Input id="document-typed" value={typed} maxLength={200} autoComplete="name" onChange={(e) => fill({ signature: { kind: 'typed', value: e.target.value } })} disabled={busy} data-testid="document-typed" />
                      </div>
                    ) : (
                      <SignaturePad label={t('money.documentSign.drawLabel')} clearLabel={t('money.documentSign.clear')} disabled={busy} onChange={setDrawn} />
                    )}
                  </section>
                ) : null}
                {payment}
                {canSign ? <p className="text-small text-text-muted">{t(approver ? 'money.documentSign.agreeApprove' : 'money.documentSign.agree')}</p> : null}
                {error ? <Notice tone="danger" title={t('money.documentSign.refused')} description={error} /> : null}
                <div className="flex flex-wrap justify-end gap-2">
                  {canSign ? (
                    <Button
                      onClick={() => {
                        setError(null);
                        setDeclining(true);
                      }}
                      disabled={busy}
                      data-testid="document-decline"
                    >
                      {t('money.documentSign.decline')}
                    </Button>
                  ) : null}
                  <Button variant="primary" type="submit" disabled={busy || signature === null || mustPick} data-testid="document-sign-submit">
                    {submitLabel}
                  </Button>
                </div>
              </form>
            ) : null}
          </>
        )}
      </div>
    </VisitorPage>
  );
}
