// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, cn } from '@mados/ui';
import { Banknote, CircleAlert, CircleCheck, CircleMinus, CreditCard, ExternalLink, MoreHorizontal, Plus, type LucideIcon } from 'lucide-react';
import { Link, useParams } from '@tanstack/react-router';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError, errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { ReadState } from '../common.tsx';
import { ConfirmDialog } from './list-parts.tsx';
import { PAYMENT_READS, type Provider } from './types.ts';
import { paymentAccountNames } from '../../shared/payment-account-name.ts';

type Listed = ToolOutput<'payments.accounts.list'>['accounts'][number];

export function PaymentAccountsSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const api = useApi();
  const toast = useToast();
  const { refuse } = useSettingsAccess();
  const [connecting, setConnecting] = useState<string | null>(null);
  const [continuing, setContinuing] = useState<string | null>(null);
  const [checking, setChecking] = useState<string | null>(null);
  const [disconnecting, setDisconnecting] = useState<Listed | null>(null);
  const [showGone, setShowGone] = useState(false);
  const list = useToolQuery('payments.accounts.list', {});
  const providers = useToolQuery('payments.providers.list', {});
  const titleOf = (id: string) => providers.data?.providers.find((p) => p.id === id)?.title ?? id.split(/[-_]/).map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(' ');
  const countryName = useCountryName();
  const offered = providers.data?.providers ?? [];
  const noneReady = list.data !== undefined && !list.data.accounts.some((a) => a.status === 'ready');
  const unserved = !api.accountScope && noneReady && providers.data?.country && !offered.some((p) => p.servesCountry !== false) ? providers.data.country : null;
  const nameOf = (a: Listed) => (a.name === null ? t('money.accounts.unnamed', { provider: titleOf(a.provider) }) : paymentAccountNames(list.data?.accounts ?? [], titleOf)(a));
  const makeDefault = (a: Listed) =>
    void change({ tool: 'payments.accounts.set-default', input: { id: a.id }, manage: true, done: () => t('money.accounts.madeDefault', { name: nameOf(a) }), refresh: PAYMENT_READS });
  const disconnect = async (a: Listed) => {
    await change({ tool: 'payments.accounts.disconnect', input: { id: a.id }, manage: true, done: () => t('money.accounts.disconnected', { name: nameOf(a) }), refresh: PAYMENT_READS });
    setDisconnecting(null);
  };
  const continueSetup = async (account: Listed) => {
    setContinuing(account.id);
    try {
      const { onboardingUrl } = await api.call('payments.accounts.onboarding', { id: account.id });
      window.location.assign(withBack(onboardingUrl));
    } catch (caught) {
      setContinuing(null);
      const message = caught instanceof ToolCallError ? caught.message : t('money.accounts.continueFailed');
      if (caught instanceof ToolCallError && caught.code === 'forbidden') refuse(message);
      toast({ message, tone: 'danger' });
    }
  };
  const checkAgain = async (account: Listed) => {
    setChecking(account.id);
    try {
      await api.call('payments.accounts.list', { check: account.id });
      api.cache.invalidate('payments.accounts.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setChecking(null);
    }
  };
  const readyTwin = (a: Listed, all: readonly Listed[]) => (a.status === 'onboarding' ? (all.find((o) => o.id !== a.id && o.provider === a.provider && o.status === 'ready') ?? null) : null);
  const unfinished = disconnecting !== null && disconnecting.status === 'onboarding';
  return (
    <SettingsSection data-testid="payment-accounts">
      <SectionHeader
        title={t('settings.section.payment-accounts')}
        actions={
          <Button variant="primary" onClick={() => setConnecting('')} data-testid="connect-payment-account">
            <Icon icon={Plus} size="sm" />
            {t('money.accounts.connect')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {unserved ? <UnservedNotice country={countryName(unserved)} /> : null}
      <h3 className="pt-2 text-heading text-text">{t('money.accounts.connectedGroup')}</h3>
      <SettingsList>
        <ReadState
          query={list}
          empty={(d) => d.accounts.length === 0}
          icon={CreditCard}
          emptyTitle={t('money.accounts.empty')}
          testId="payment-accounts"
        >
          {(d) => {
            const live = d.accounts.filter((a) => a.status !== 'disconnected');
            const gone = d.accounts.filter((a) => a.status === 'disconnected');
            const row = (a: Listed) => {
              const twin = readyTwin(a, d.accounts);
              return (
                <AccountRow
                  key={a.id}
                  account={a}
                  name={nameOf(a)}
                  showId={a.name === null && d.accounts.some((o) => o.id !== a.id && o.provider === a.provider && o.name === null && o.status !== 'disconnected')}
                  provider={titleOf(a.provider)}
                  twinName={twin ? nameOf(twin) : null}
                  continuing={continuing === a.id}
                  onContinue={() => void continueSetup(a)}
                  checking={checking === a.id}
                  onCheck={() => void checkAgain(a)}
                  onMakeDefault={() => makeDefault(a)}
                  onDisconnect={() => setDisconnecting(a)}
                />
              );
            };
            return (
              <>
                {live.length > 0 ? (
                  <ul className="flex min-w-0 flex-col" aria-label={t('money.accounts.connectedGroup')} data-testid="payment-accounts-list">
                    {live.map(row)}
                  </ul>
                ) : (
                  <p className="py-3 text-body text-text-muted">{t('money.accounts.empty')}</p>
                )}
                {gone.length > 0 ? (
                  <div className="flex flex-col items-start gap-1 pt-2">
                    <Button size="sm" variant="ghost" aria-expanded={showGone} onClick={() => setShowGone(!showGone)} data-testid="payment-accounts-gone-toggle">
                      {showGone ? t('money.accounts.hideDisconnected') : t('money.accounts.showDisconnected', { count: gone.length })}
                    </Button>
                    {showGone ? (
                      <ul className="flex w-full min-w-0 flex-col" aria-label={t('money.accounts.disconnectedGroup')} data-testid="payment-accounts-gone">
                        {gone.map(row)}
                      </ul>
                    ) : null}
                  </div>
                ) : null}
              </>
            );
          }}
        </ReadState>
      </SettingsList>
      {(providers.data?.providers.length ?? 0) === 0 && api.accountScope ? null : <h3 className="pt-4 text-heading text-text">{t('money.accounts.providersGroup')}</h3>}
      <SettingsList>
        <ul className="flex flex-col" data-testid="payment-providers">
          {(providers.data?.providers ?? []).map((p) => (
            <ProviderRow
              key={p.id}
              provider={p}
              country={providers.data?.country ? countryName(providers.data.country) : ''}
              connected={(list.data?.accounts ?? []).filter((a) => a.provider === p.id && a.status === 'ready').length}
              onConnect={() => setConnecting(p.id)}
            />
          ))}
          {api.accountScope ? null : <ManualMethodsRow />}
        </ul>
      </SettingsList>
      <ConnectDialog open={connecting !== null} initial={connecting ?? ''} providers={offered} homeCountry={providers.data?.country ?? null} accountScope={api.accountScope} onClose={() => setConnecting(null)} />
      <ConfirmDialog
        open={disconnecting !== null}
        title={disconnecting === null ? '' : unfinished ? t('money.accounts.removeTitle', { provider: titleOf(disconnecting.provider) }) : t('money.accounts.disconnectTitle', { name: nameOf(disconnecting) })}
        description={disconnecting === null ? '' : t(unfinished ? 'money.accounts.removeWhat' : 'money.accounts.disconnectWhat', { provider: titleOf(disconnecting.provider) })}
        confirm={unfinished ? t('money.accounts.remove') : t('money.accounts.disconnect')}
        keep={t('money.accounts.keep')}
        onConfirm={() => (disconnecting ? void disconnect(disconnecting) : undefined)}
        onClose={() => setDisconnecting(null)}
        testId="payment-account-disconnect"
      />
    </SettingsSection>
  );
}

function standing(a: Listed, provider: string, twinName: string | null, t: ReturnType<typeof useApp>['t']): { words: string; icon: LucideIcon; tone: string } {
  if (a.status === 'disconnected') return { words: t('money.accounts.state.disconnected'), icon: CircleMinus, tone: 'text-text-muted' };
  if (a.status === 'ready') {
    return a.requirements.length > 0
      ? { words: t('money.accounts.state.readyNeeds', { provider }), icon: CircleAlert, tone: 'text-warning' }
      : { words: t('money.accounts.state.ready'), icon: CircleCheck, tone: 'text-success' };
  }
  if (twinName !== null) return { words: t('money.accounts.state.twin', { name: twinName }), icon: CircleAlert, tone: 'text-warning' };
  return { words: t('money.accounts.state.onboarding', { provider }), icon: CircleAlert, tone: 'text-warning' };
}

function AccountRow({ account: a, name, showId, provider, twinName, continuing, onContinue, checking, onCheck, onMakeDefault, onDisconnect }: {
  account: Listed;
  name: string;
  showId: boolean;
  provider: string;
  twinName: string | null;
  continuing: boolean;
  onContinue: () => void;
  checking: boolean;
  onCheck: () => void;
  onMakeDefault: () => void;
  onDisconnect: () => void;
}) {
  const { t } = useApp();
  const countryName = useCountryName();
  const state = standing(a, provider, twinName, t);
  const facts = [a.name === null ? null : provider, a.country ? countryName(a.country) : null].filter((f): f is string => f !== null);
  const gone = a.status === 'disconnected';
  const menu = (
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" aria-label={t('money.accounts.more', { name })} data-testid="payment-account-more">
          <Icon icon={MoreHorizontal} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="end">
        <MenuItem onSelect={onDisconnect} data-testid="payment-account-disconnect-open">
          {t('money.accounts.disconnect')}
        </MenuItem>
      </MenuContent>
    </Menu>
  );
  return (
    <li className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border py-3 last:border-b-0" data-testid={`payment-account-${a.provider}`} data-account={a.id} data-status={a.status}>
      <span className={cn('flex size-avatar-40 shrink-0 items-center justify-center rounded-md border border-border bg-surface-subtle', gone ? 'text-text-muted' : 'text-text-secondary')} aria-hidden>
        <Icon icon={CreditCard} />
      </span>
      <div className="flex min-w-0 flex-1 basis-60 flex-col gap-0.5">
        <span className="flex min-w-0 flex-wrap items-center gap-2">
          <span className={cn('min-w-0 break-words text-body-medium', gone ? 'text-text-muted' : 'text-text')} data-testid="payment-account-name">
            {name}
          </span>
          {a.isDefault && !gone ? <Badge tone="accent">{t('money.accounts.default')}</Badge> : null}
        </span>
        {facts.length > 0 || showId ? (
          <span className="flex min-w-0 flex-wrap items-baseline gap-x-2 text-small text-text-muted">
            {facts.length > 0 ? <span>{facts.join(' · ')}</span> : null}
            {showId ? <Mono className="min-w-0 break-all text-text-muted">{a.providerAccountId}</Mono> : null}
          </span>
        ) : null}
        <span className={cn('flex min-w-0 items-start gap-1.5 pt-0.5 text-small', state.tone)} data-testid="payment-account-state">
          <Icon icon={state.icon} size="sm" className="mt-0.5 shrink-0" />
          <span className="min-w-0">{state.words}</span>
        </span>
      </div>
      {gone ? null : (
        <div className="ms-auto flex shrink-0 flex-wrap items-center justify-end gap-2">
          {a.status === 'onboarding' && a.provider !== 'stripe-relay' ? (
            <Button size="sm" disabled={checking} onClick={onCheck} data-testid="check-payment-account">
              {t('money.accounts.checkAgain')}
            </Button>
          ) : null}
          {a.status === 'onboarding' && twinName !== null ? (
            <>
              <Button size="sm" variant="danger" onClick={onDisconnect} data-testid="payment-account-remove">
                {t('money.accounts.remove')}
              </Button>
              <Button size="sm" disabled={continuing} onClick={onContinue} data-testid="continue-payment-account">
                <Icon icon={ExternalLink} size="sm" />
                {t('money.accounts.continue')}
              </Button>
            </>
          ) : a.status === 'onboarding' ? (
            <>
              <Button size="sm" variant="primary" disabled={continuing} onClick={onContinue} data-testid="continue-payment-account">
                <Icon icon={ExternalLink} size="sm" />
                {t('money.accounts.continue')}
              </Button>
              {menu}
            </>
          ) : (
            <>
              {a.isDefault ? null : (
                <Button size="sm" onClick={onMakeDefault} data-testid="payment-account-make-default">
                  {t('money.accounts.makeDefault')}
                </Button>
              )}
              {menu}
            </>
          )}
        </div>
      )}
    </li>
  );
}

function UnservedNotice({ country }: { country: string }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  return (
    <Notice
      tone="info"
      title={t('money.accounts.unservedTitle', { country })}
      data-testid="payments-unserved"
      action={
        subAccountId ? (
          <Button asChild size="sm">
            <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-manual-methods' }}>
              {t('money.accounts.unservedAction')}
            </Link>
          </Button>
        ) : null
      }
    />
  );
}

function ProviderRow({ provider, country, connected, onConnect }: { provider: Provider; country: string; connected: number; onConnect: () => void }) {
  const { t } = useApp();
  const outside = provider.servesCountry === false;
  const about = outside
    ? t('money.accounts.notInCountry', { provider: provider.title, country })
    : t('money.accounts.aboutAny', { methods: provider.methods.map((m) => t(`money.method.${m}` as MessageKey) || m).join(', ') });
  return (
    <li className="flex flex-wrap items-center gap-3 border-b border-border py-3 last:border-b-0" data-testid={`payment-provider-${provider.id}`}>
      <span className="flex size-avatar-40 shrink-0 items-center justify-center rounded-md border border-border bg-surface-subtle text-text-secondary" aria-hidden>
        <Icon icon={CreditCard} />
      </span>
      <div className="flex min-w-0 flex-1 basis-60 flex-col gap-0.5">
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-body-medium text-text">{provider.title}</span>
          {outside ? <Badge tone="warning">{t('money.accounts.notInCountryBadge', { country })}</Badge> : null}
        </span>
        <span className="text-small text-text-muted">{about}</span>
      </div>
      <Button variant={outside ? 'ghost' : 'secondary'} onClick={onConnect} data-testid={`connect-provider-${provider.id}`}>
        {connected > 0 ? t('money.accounts.connectAnother') : t('money.accounts.connectShort')}
      </Button>
    </li>
  );
}

function ManualMethodsRow() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const read = useToolQuery('payments.manual-methods.get', {});
  const on = (read.data?.methods ?? []).filter((m) => m.on).map((m) => t(`money.method.${m.method}` as MessageKey));
  return (
    <li className="flex flex-wrap items-center gap-3 border-b border-border py-3 last:border-b-0" data-testid="payment-provider-manual">
      <span className="flex size-avatar-40 shrink-0 items-center justify-center rounded-md border border-border bg-surface-subtle text-text-secondary" aria-hidden>
        <Icon icon={Banknote} />
      </span>
      <div className="flex min-w-0 flex-1 basis-60 flex-col gap-0.5">
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-body-medium text-text">{t('money.accounts.manual')}</span>
          {on.length > 0 ? <Badge tone="success">{t('money.accounts.manualOn', { methods: on.join(', ') })}</Badge> : null}
        </span>
        {on.length > 0 ? null : <span className="text-small text-text-muted">{t('money.accounts.manualAbout')}</span>}
      </div>
      {subAccountId ? (
        <Button asChild>
          <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-manual-methods' }} data-testid="manual-methods-settings">
            {on.length > 0 ? t('money.accounts.manage') : t('money.accounts.setUp')}
          </Link>
        </Button>
      ) : null}
    </li>
  );
}

function withBack(link: string): string {
  const url = new URL(link);
  url.searchParams.set('back', window.location.href);
  return url.href;
}

function ConnectDialog({ open, initial, providers, homeCountry, accountScope, onClose }: { open: boolean; initial: string; providers: Provider[]; homeCountry: string | null; accountScope: boolean; onClose: () => void }) {
  const { t } = useApp();
  const countryName = useCountryName();
  const api = useApi();
  const { refuse } = useSettingsAccess();
  const [provider, setProvider] = useState<string>('');
  const [seen, setSeen] = useState<string | null>(null);
  const stamp = open ? initial : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setProvider(initial);
  }
  const [country, setCountry] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const chosen = provider || providers[0]?.id || '';
  const chosenProvider = providers.find((p) => p.id === chosen);
  const countryNeeded = accountScope && chosenProvider?.needsCountry === true;
  const outsideIn = country !== '' ? (chosenProvider?.countries && !chosenProvider.countries.includes(country) ? country : null) : chosenProvider?.servesCountry === false ? homeCountry : null;
  const close = () => {
    setError(null);
    setBusy(false);
    onClose();
  };
  const connect = async () => {
    setError(null);
    setBusy(true);
    try {
      const { data } = await api.change('payments.accounts.connect', { provider: chosen, ...(country ? { country } : {}) });
      api.cache.invalidate(...PAYMENT_READS);
      window.addEventListener('pagehide', close, { once: true });
      window.location.assign(withBack(data.onboardingUrl));
    } catch (caught) {
      const refused = errorOf(caught);
      if (refused.code === 'forbidden') refuse(refused.message);
      setError(refused);
      setBusy(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('money.accounts.connect')} closeLabel={t('shell.close')} data-testid="connect-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t('money.accounts.refused')} description={error.message} /> : null}
          {outsideIn && chosenProvider ? (
            <Notice
              tone="warning"
              title={t('money.accounts.notInCountry', { provider: chosenProvider.title, country: countryName(outsideIn) })}
              description={t('money.accounts.otherCountry', { provider: chosenProvider.title })}
              data-testid="connect-not-in-country"
            />
          ) : null}
          <FieldRow label={t('money.accounts.provider')} htmlFor="connect-provider">
            <Select value={chosen} onValueChange={setProvider}>
              <SelectTrigger id="connect-provider">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {providers.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.title}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('money.accounts.country')} htmlFor="connect-country">
            <CountryPicker
              id="connect-country"
              testId="connect-country"
              value={country}
              onChange={setCountry}
              {...(countryNeeded ? {} : { empty: accountScope ? t('shared.country.notGiven') : t('money.accounts.countryFromProfile') })}
            />
            {accountScope && countryNeeded ? <p className="pt-1 text-small text-text-muted">{t('money.accounts.countryNoteAccountNeeded')}</p> : null}
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={close}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || !chosen || (countryNeeded && country === '') || outsideIn !== null} onClick={() => void connect()} data-testid="connect-submit">
              {t('money.accounts.connect')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
