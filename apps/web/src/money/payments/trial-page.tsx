// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { useMoney } from '../common.tsx';
import { LinkFailed, VisitorPage, pageBusiness, useSaid } from './visitor-page.tsx';

export function TrialPageScreen() {
  const { t, format } = useApp();
  const money = useMoney();
  const said = useSaid();
  const { token } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<ToolOutput<'payments.trial-pages.get'> | null>(null);
  const [failure, setFailure] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!token) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.trial-pages.get', { token })).then((found) => {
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

  const cancel = async () => {
    if (!client || !token) return;
    setBusy(true);
    setError(null);
    try {
      setPage(await client.call('payments.trial-pages.cancel', { token }));
    } catch (caught) {
      setError(said(caught));
    }
    setBusy(false);
  };

  const day = (on: string) => new Intl.DateTimeFormat(format.dateLocale, { timeZone: 'UTC', dateStyle: 'long' }).format(new Date(`${on}T00:00:00Z`));

  return (
    <VisitorPage title={t('money.trial.title')} testId="trial-page" theme={page?.theme} business={pageBusiness(page)}>
      {failure ? (
        <LinkFailed error={failure} title={t('money.trial.notFound')} description={t('money.trial.notFoundDescription')} />
      ) : page === null ? (
        <p className="text-body text-text-muted">{t('money.card.loading')}</p>
      ) : (
        <>
          <div className="flex flex-col gap-1">
            <p className="text-body-medium text-text">{page.product}</p>
            {page.charge ? <p className="text-body text-text">{t('money.trial.charge', { amount: money(page.charge.amount), date: day(page.charge.on) })}</p> : null}
          </div>
          {error ? <Notice tone="danger" title={t('money.trial.failed')} description={error} /> : null}
          {page.cancelled ? (
            <Notice tone="success" title={t('money.trial.cancelled')} data-testid="trial-cancelled" />
          ) : (
            <Button variant="primary" disabled={busy} onClick={() => void cancel()}>
              {t('money.trial.cancel')}
            </Button>
          )}
        </>
      )}
    </VisitorPage>
  );
}
