// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Input, Label, Notice } from '@mados/ui';
import { Download, TriangleAlert } from 'lucide-react';
import { useEffect, useId, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed, useBootSession } from '../api/boot.ts';
import { BILLING_HREF } from './billing-settings.tsx';
import { useApp } from '../app-context.tsx';
import { SectionHeader } from '../settings/access.tsx';
import { useToast } from '../shell/toasts.tsx';
import { SettingsCard } from '../settings/section.tsx';
import { AppLink, errorOf, FormDialog } from './parts.tsx';
import { RunningProducts } from './resale-holders.tsx';
import { RunningAds, useRunningAds } from './running-ads.tsx';
import type { ToolCallError } from '../api/tools.ts';

interface Closed {
  closedAt: string | null;
  purgeAt: string | null;
  walletNotice: string;
}

export function ExportOffer({ title, card = false }: { title?: string; card?: boolean } = {}) {
  const { t, format } = useApp();
  const api = useApi();
  const found = useToolQuery('data-exports.list', {});
  const refresh = found.refresh;
  const latest = found.data?.exports[0];
  const running = latest?.status === 'running';
  const ready = latest?.status === 'ready' ? latest : null;
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => void refresh(), 3000);
    return () => window.clearInterval(timer);
  }, [running, refresh]);
  const act = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };
  const start = () =>
    act(async () => {
      await api.change('data-exports.start', {});
      await refresh();
    });
  const download = (id: string) =>
    act(async () => {
      const { downloadUrl } = await api.call('data-exports.get', { id });
      if (downloadUrl) window.location.assign(downloadUrl);
      else await refresh();
    });
  const size = card ? 'md' : 'sm';
  const action = (
    <div className="flex flex-wrap items-center gap-2">
      {ready ? (
        <Button variant="secondary" size={size} onClick={() => void download(ready.id)} disabled={busy} data-testid="close-export-download">
          <Icon icon={Download} size="sm" />
          {t('account.close.export.download')}
        </Button>
      ) : null}
      <Button variant={ready ? 'ghost' : 'secondary'} size={size} onClick={() => void start()} disabled={busy || running || !(found.data || found.error)} data-testid="close-export-start">
        {ready ? null : <Icon icon={Download} size="sm" />}
        {t(running ? 'account.close.export.running' : ready ? 'account.close.export.again' : card ? 'account.close.export.short' : 'account.close.export.start')}
      </Button>
    </div>
  );
  const failed = latest?.status === 'failed' ? <Notice tone="danger" title={t('account.close.export.failed')} description={latest.error ?? undefined} data-testid="close-export-failed" /> : null;
  const refused = error ? <Notice tone="danger" title={t('account.refused')} description={error.message} /> : null;
  const said = running
    ? t('account.close.export.wait')
    : ready?.expiresAt
      ? t('account.close.export.until', { when: format.dateTime(new Date(ready.expiresAt)) })
      : null;
  const state = said || failed || refused ? (
    <>
      {said ? <p className="text-small text-text-muted" data-testid="close-export-state">{said}</p> : null}
      {failed}
      {refused}
    </>
  ) : null;
  if (card)
    return (
      <SettingsCard title={title ?? t('account.close.export.title')} footer={action} data-testid="close-export">
        {state ? <div className="flex flex-col gap-3 px-6 py-4">{state}</div> : null}
      </SettingsCard>
    );
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid="close-export">
      <p className="text-body-medium text-text">{title ?? t('account.close.export.title')}</p>
      {action}
      {state}
    </div>
  );
}

function WalletWarning() {
  const { t, format } = useApp();
  const wallet = useToolQuery('wallet.get', {});
  const balance = wallet.data?.account?.balance;
  return (
    <Notice
      tone="warning"
      title={t('account.close.wallet.title')}
      description={
        balance ? <span data-testid="close-wallet-notice">{t('account.close.wallet.balance', { amount: format.micros(balance.amountMicros, balance.currency) })}</span> : null
      }
    />
  );
}

function NumbersWarning() {
  const { t } = useApp();
  const phone = useToolQuery('phone.overview.get', {});
  if (!phone.data?.boughtNumbers) return null;
  return <Notice tone="warning" title={t('account.close.numbers.title')} description={t('account.close.numbers.keep')} data-testid="close-numbers-notice" />;
}

const OPENED_READS = ['accounts.state.get', 'clients.list', 'session.get', 'billing.get'];

export function ClosedNotice({ closed, onReopened }: { closed: Closed; onReopened: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [reopening, setReopening] = useState(false);
  const [reopenError, setReopenError] = useState<string | null>(null);
  const reopen = async () => {
    setReopening(true);
    setReopenError(null);
    try {
      await api.change('accounts.reopen', {});
      onReopened();
      api.cache.invalidate(...OPENED_READS);
      toast({ message: t('account.close.reopened') });
    } catch (caught) {
      setReopenError(errorOf(caught).message);
    } finally {
      setReopening(false);
    }
  };
  return (
    <Notice
      tone="danger"
      title={t('account.close.done')}
      description={
        <span className="flex flex-col gap-1">
          <span>{closed.purgeAt ? t('account.close.until', { date: format.date(new Date(closed.purgeAt)) }) : closed.walletNotice}</span>
          {reopenError ? (
            <span className="text-danger" role="alert" data-testid="close-reopen-error">
              {reopenError}
            </span>
          ) : null}
        </span>
      }
      action={
        closed.closedAt !== null ? (
          <Button size="sm" onClick={() => void reopen()} disabled={reopening} data-testid="close-reopen">
            {t('account.close.reopen')}
          </Button>
        ) : undefined
      }
      data-testid="close-done"
    />
  );
}

export function ClosedAccount({ closedAt, purgeAt }: { closedAt: string; purgeAt: string | null }) {
  const { t } = useApp();
  const [reopened, setReopened] = useState(false);
  return (
    <div className="flex max-w-180 flex-col gap-4 px-4 py-5 md:px-6" data-testid="agency-closed">
      {reopened ? null : <ClosedNotice closed={{ closedAt, purgeAt, walletNotice: '' }} onReopened={() => setReopened(true)} />}
      <ExportOffer card title={t('account.closed.export.title')} />
      <div>
        <Button asChild size="sm" variant="secondary">
          <AppLink href={BILLING_HREF}>{t('account.billing.open')}</AppLink>
        </Button>
      </div>
    </div>
  );
}

export function CloseAccountSection() {
  const { t } = useApp();
  const api = useApi();
  const me = useBootSession();
  const state = useToolQuery('accounts.state.get', {});
  const { allowed } = useAllowed(['accounts.close']);
  const name = me.data?.account.name ?? state.data?.name ?? '';
  const [open, setOpen] = useState(false);
  const [typed, setTyped] = useState('');
  const [justClosed, setClosed] = useState<Closed | null>(null);
  const [reopened, setReopened] = useState(false);
  const stateClosed = state.data?.closedAt ?? null;
  const closed = justClosed ?? (stateClosed !== null && !reopened ? { closedAt: stateClosed, purgeAt: state.data?.purgeAt ?? null, walletNotice: '' } : null);
  const field = useId();
  const ads = useRunningAds(open);

  return (
    <div className="flex max-w-180 flex-col gap-4" data-testid="settings-close-account">
      <SectionHeader title={t('account.close.title')} />
      <Card title={t('account.close.what')}>
        <ul className="flex list-disc flex-col gap-1 py-3 ps-8 pe-4 text-body text-text-secondary">
          <li>{t('account.close.point.pause')}</li>
          <li>{t('account.close.point.signOut')}</li>
          <li>{t('account.close.point.reopen')}</li>
          <li>{t('account.close.point.audiences')}</li>
          <li>{t('account.close.point.before')}</li>
        </ul>
      </Card>
      {closed ? (
        <ClosedNotice
          closed={closed}
          onReopened={() => {
            setClosed(null);
            setReopened(true);
          }}
        />
      ) : allowed?.has('accounts.close') && state.data ? (
        <div>
          <Button
            variant="danger"
            onClick={() => {
              setTyped('');
              setOpen(true);
            }}
            data-testid="close-account-start"
          >
            <Icon icon={TriangleAlert} size="sm" />
            {t('account.close.start')}
          </Button>
        </div>
      ) : null}
      <FormDialog
        open={open}
        onClose={() => setOpen(false)}
        title={t('account.close.confirmTitle', { name })}
        submit={t('account.close.confirm')}
        tone="danger"
        disabled={name === '' || typed.trim() !== name || ads.loading}
        fields={['confirmName']}
        testId="close-account-dialog"
        onSubmit={async () => {
          try {
            const { data: result } = await api.change('accounts.close', { confirmName: typed.trim(), ...ads.answer });
            setReopened(false);
            setClosed(result);
            return null;
          } catch (caught) {
            ads.refresh();
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <>
            <RunningProducts />
            <RunningAds ads={ads} named leaving />
            <ExportOffer />
            <NumbersWarning />
            <WalletWarning />
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={field}>{t('account.close.typeName', { name })}</Label>
              <Input id={field} value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" data-testid="close-account-name" />
              {error?.fieldMessage('confirmName') ? <p className="text-small text-danger">{error.fieldMessage('confirmName')}</p> : null}
            </div>
          </>
        )}
      </FormDialog>
    </div>
  );
}
