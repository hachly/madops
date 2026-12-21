// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Label, Mono, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { errorOf } from '../common.tsx';
import { BankCheckFrame, bankCheckOver } from './bank-check.tsx';
import type { CheckoutTheme } from './checkout-theme.ts';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';

interface CardLinkPage {
  theme: CheckoutTheme;
  business: string;
  businessLogoUrl: string | null;
  agreement: string;
  status: 'open' | 'agreed' | 'saved';
  fieldsUrl: string | null;
  provider: string | null;
  card: { brand: string; last4: string; expMonth: number; expYear: number } | null;
  expiresAt: string;
  check?: { url: string } | null;
}

const CONFIRM_WAIT_MS = 30_000;
const CONFIRM_POLL_MS = 500;

async function linkClient(token: string): Promise<{ client: VisitorClient; page: CardLinkPage } | null> {
  const found = await visitorForLink((client) => client.call('payments.card-links.page', { token }));
  return found.error ? null : { client: found.client, page: found.data };
}


const pause = (ms: number) => new Promise((resolve) => window.setTimeout(resolve, ms));

export function CardSaveScreen() {
  const { t } = useApp();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<CardLinkPage | null>(null);
  const [missing, setMissing] = useState(false);
  const [agreed, setAgreed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const frame = useRef<HTMLIFrameElement>(null);
  useFieldsHeight(frame);
  const [check, setCheck] = useState<string | null>(null);
  const checkFrame = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    if (!token) return;
    let live = true;
    void linkClient(token).then((found) => {
      if (!live) return;
      if (found === null) setMissing(true);
      else {
        setClient(found.client);
        setPage(found.page);
      }
    });
    return () => {
      live = false;
    };
  }, [token]);

  const save = async () => {
    if (!client || !token) return;
    setBusy(true);
    setError(null);
    try {
      const card = await tokenizeCard(frame.current, t('money.card.fieldsSilent'));
      let now = await client.call('payments.card-links.confirm', { token, card });
      if (now.check) {
        setCheck(now.check.url);
        const over = await bankCheckOver(checkFrame);
        setCheck(null);
        if (!over.ok) throw new Error(over.message ?? t('money.check.failed'));
      }
      for (let waited = 0; now.status !== 'saved' && waited < CONFIRM_WAIT_MS; waited += CONFIRM_POLL_MS) {
        await pause(CONFIRM_POLL_MS);
        now = await client.call('payments.card-links.page', { token });
      }
      setPage(now);
      if (now.status !== 'saved') setError(t('money.card.waiting'));
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setBusy(false);
  };

  return (
    <VisitorPage title={t('money.card.title')} testId="card-save" theme={page?.theme} business={pageBusiness(page)}>
      {missing ? (
        <Notice tone="danger" title={t('money.card.notFound')} description={t('money.card.notFoundDescription')} />
      ) : page === null ? (
        <p className="text-body text-text-muted">{t('money.card.loading')}</p>
      ) : page.status === 'saved' && page.card ? (
        <div className="flex flex-col gap-3">
          <Notice tone="success" title={t('money.card.done')} />
          <p className="flex items-center justify-between text-body">
            <span className="text-text-muted">{page.card.brand}</span>
            <Mono>
              •••• {page.card.last4} · {String(page.card.expMonth).padStart(2, '0')}/{String(page.card.expYear).slice(-2)}
            </Mono>
          </p>
        </div>
      ) : (
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {check ? (
            <>
              <Notice tone="info" title={t('money.check.title')} />
              <BankCheckFrame url={check} title={t('money.check.title')} frame={checkFrame} />
            </>
          ) : page.fieldsUrl ? (
            <iframe ref={frame} title={t('money.card.fields')} src={page.fieldsUrl} className="h-40 w-full rounded-sm border border-border" />
          ) : (
            <Notice tone="danger" title={t('money.card.closed')} />
          )}
          <div className="flex items-start gap-2">
            <Checkbox id="card-agree" checked={agreed} onCheckedChange={(v) => setAgreed(v === true)} />
            <Label htmlFor="card-agree">{page.agreement}</Label>
          </div>
          {error ? <Notice tone="danger" title={t('money.card.refused')} description={error} /> : null}
          <Button variant="primary" type="submit" disabled={busy || !agreed || !page.fieldsUrl}>
            {t('money.card.save')}
          </Button>
        </form>
      )}
    </VisitorPage>
  );
}
