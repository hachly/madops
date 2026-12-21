// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice, Tabs, TabsList, TabsTrigger, Textarea } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { errorOf, useLocalDate } from '../common.tsx';
import { PdfView } from '../pdf-view.tsx';
import { BankCheckFrame, bankCheckOver } from './bank-check.tsx';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';
import { DeclineForm, ProseSigning, SignedNotice, stillToSign, type SignInput } from './document-signing.tsx';
import { SignaturePad } from './signature-pad.tsx';
import { downloadPdf } from './prose.ts';

type SignerPage = ToolOutput<'payments.documents.open'>;
type Signature = ToolInput<'payments.documents.sign'>['signature'];

type Outcome = { kind: 'signed'; payment: 'none' | 'paid' | 'processing' } | { kind: 'declined' };

const messageOf = (caught: unknown): string => (caught instanceof ToolCallError ? caught.message : caught instanceof Error ? caught.message : errorOf(caught).message);

export function DocumentSignScreen() {
  const { t } = useApp();
  const localDate = useLocalDate();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<SignerPage | null>(null);
  const [failure, setFailure] = useState<ToolCallError | null>(null);
  const [mode, setMode] = useState<Signature['kind']>('typed');
  const [typed, setTyped] = useState('');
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

  const signature: Signature | null = mode === 'typed' ? (typed.trim() ? { kind: 'typed', value: typed.trim() } : null) : drawn ? { kind: 'drawn', value: drawn } : null;

  const sign = async (given?: SignInput) => {
    const mark = given?.signature ?? signature;
    if (!client || !token || !page || !mark) return;
    setBusy(true);
    setError(null);
    try {
      const card = page.fieldsUrl ? await tokenizeCard(frame.current, t('money.card.fieldsSilent')) : undefined;
      const done = await client.call('payments.documents.sign', {
        token,
        signature: mark,
        ...(given?.initials ? { initials: given.initials } : {}),
        ...(given ? { values: given.values } : {}),
        ...(card === undefined ? {} : { card }),
      });
      setPage((was) => (was ? { ...was, you: done.you, payUrl: done.payUrl, document: { ...was.document, status: done.status, invoiceId: done.invoiceId, recipients: done.recipients, business: done.business } } : was));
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
  const approver = you?.role === 'approver';
  const active = page !== null && doc !== undefined && page.closed === null && doc.status !== 'completed' && doc.status !== 'declined' && you?.role !== 'viewer';
  const canSign = active && you !== undefined && you.status !== 'signed' && you.status !== 'declined' && you.yourTurn;
  const canPay = active && you?.status === 'signed' && fieldsUrl !== null;
  const showForm = outcome === null && check === null && (canSign || canPay);

  const standing = () => {
    if (!page || !doc || !you) return null;
    if (outcome?.kind === 'declined') return <Notice tone="info" title={t('money.documentSign.declined')} />;
    if (outcome?.kind === 'signed')
      return (
        <Notice
          tone="success"
          title={t(approver ? 'money.documentSign.approved' : 'money.documentSign.signed')}
          description={t(
            outcome.payment === 'paid' ? 'money.documentSign.paidDescription' : outcome.payment === 'processing' ? 'money.documentSign.processingDescription' : 'money.documentSign.signedDescription',
          )}
        />
      );
    if (doc.status === 'completed')
      return (
        <div className="flex flex-col gap-3">
          <Notice tone="success" title={t('money.documentSign.completed')} />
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
    if (you.status === 'signed') return <Notice tone="success" title={t(approver ? 'money.documentSign.approved' : 'money.documentSign.signed')} description={t('money.documentSign.signedDescription')} />;
    if (!you.yourTurn) return <Notice tone="info" title={t('money.documentSign.notYourTurn')} />;
    return null;
  };

  const submitLabel = canSign
    ? t(fieldsUrl ? (approver ? 'money.documentSign.approveAndPay' : 'money.documentSign.signAndPay') : approver ? 'money.documentSign.approve' : 'money.documentSign.sign')
    : t('money.documentSign.pay');

  if (page !== null && doc !== undefined && you !== undefined && page.content !== null && failure === null) {
    const signedTitle = t(approver ? 'money.documentSign.approved' : 'money.documentSign.signed');
    const waiting = stillToSign(doc, you, t);
    const payment = fieldsUrl ? (
      <section className="flex flex-col gap-2" aria-labelledby="document-payment">
        <h3 id="document-payment" className="text-body-medium text-text">
          {t('money.documentSign.payment')}
        </h3>
        <p className="text-small text-text-muted">{t('money.documentSign.paymentDescription')}</p>
        <iframe ref={frame} allow="payment" title={t('money.checkout.fields')} src={fieldsUrl} className="h-40 w-full rounded-sm border border-border" />
      </section>
    ) : null;
    const done = () => {
      if (outcome?.kind === 'signed') {
        const description =
          doc.status === 'completed' || waiting.length === 0
            ? t('money.signing.everyoneSigned')
            : t(outcome.payment === 'paid' ? 'money.documentSign.paidDescription' : outcome.payment === 'processing' ? 'money.documentSign.processingDescription' : 'money.documentSign.signedDescription');
        return <SignedNotice title={signedTitle} description={description} waiting={waiting} pdf={null} name={doc.title} />;
      }
      if (doc.status === 'completed')
        return (
          <SignedNotice title={t('money.documentSign.completed')} waiting={[]} pdf={page.pdfBase64} name={doc.title}>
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
        return <SignedNotice title={signedTitle} description={t('money.documentSign.signedDescription')} waiting={waiting} pdf={null} name={doc.title} />;
      return standing();
    };
    return (
      <main className="min-h-screen bg-bg" data-testid="document-sign">
        <ProseSigning
          page={page}
          canSign={canSign && outcome === null && !declining && check === null}
          busy={busy}
          error={error}
          payment={payment}
          onDownload={page.pdfBase64 && doc.status !== 'completed' ? () => downloadPdf(page.pdfBase64 ?? '', doc.title) : null}
          onSign={(input) => void sign(input)}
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
              {canPay && outcome === null ? (
                <form
                  className="flex flex-col gap-3 rounded-sm border border-border bg-surface p-4"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void sign({ signature: { kind: 'typed', value: '-' }, values: {} });
                  }}
                >
                  {payment}
                  {error ? <Notice tone="danger" title={t('money.documentSign.refused')} description={error} /> : null}
                  <Button variant="primary" type="submit" disabled={busy} className="min-h-11 self-end md:min-h-0" data-testid="document-pay-submit">
                    {t('money.documentSign.pay')}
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
                        <Input id="document-typed" value={typed} maxLength={200} autoComplete="name" onChange={(e) => setTyped(e.target.value)} disabled={busy} data-testid="document-typed" />
                      </div>
                    ) : (
                      <SignaturePad label={t('money.documentSign.drawLabel')} clearLabel={t('money.documentSign.clear')} disabled={busy} onChange={setDrawn} />
                    )}
                  </section>
                ) : null}
                {fieldsUrl ? (
                  <section className="flex flex-col gap-2" aria-labelledby="document-payment">
                    <h3 id="document-payment" className="text-body-medium text-text">
                      {t('money.documentSign.payment')}
                    </h3>
                    <iframe ref={frame} allow="payment" title={t('money.checkout.fields')} src={fieldsUrl} className="h-40 w-full rounded-sm border border-border" />
                  </section>
                ) : null}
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
                  <Button variant="primary" type="submit" disabled={busy || signature === null} data-testid="document-sign-submit">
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
