// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, FieldRow, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { SettingsCard } from '../settings/section.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { featureLabel } from '../shell/features.ts';
import { MoneyInput } from '../shared/money-input.tsx';
import { useToast } from '../shell/toasts.tsx';
import type { ClientDetails } from './client-parts.ts';
import { Amount, AppLink, errorOf, FormDialog, Loaded, PlanStart, type Money } from './parts.tsx';
import { RunningAds, useAsksAds, useRunningAds } from './running-ads.tsx';
import { paymentAccountNames } from '../shared/payment-account-name.ts';

interface Subscription {
  id: string;
  clientPlanId: string;
  status: string;
  price: Money;
  seats: number | null;
  paymentAccountId: string;
  currentPeriodEnd: string | null;
  cancelAt: string | null;
}

export function ClientPlan({ client }: { client: ClientDetails }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { change } = useSettingsChange();
  const seats = useToolQuery('client-plans.seats.get', { subAccountId: client.id });
  const plans = useToolQuery('client-plans.list', { brandId: client.brandId });
  const [planId, setPlanId] = useState('');
  const [overriding, setOverriding] = useState(false);
  const [price, setPrice] = useState<number | null>(null);
  const [links, setLinks] = useState<string[]>([]);
  const [moving, setMoving] = useState(false);
  const [changing, setChanging] = useState(false);
  const current = seats.data?.subscription ?? null;
  const unpaid = current?.status === 'awaiting-payment';
  const endsNow = unpaid || !current?.currentPeriodEnd || (current.status === 'past-due' && new Date(current.currentPeriodEnd) <= new Date());
  const refresh = ['client-plans.seats.get', 'clients.get', 'clients.list'] as const;
  const held = (usage: { used: number; limit: number | null }) =>
    usage.limit === null ? t('agency.client.limits.unlimited', { used: format.number(usage.used) }) : t('agency.client.limits.of', { used: format.number(usage.used), limit: format.number(usage.limit) });
  const picked = plans.data?.plans.find((p) => p.id === planId);
  const planName = picked?.name ?? '';
  const runs = current !== null && !unpaid && current.status !== 'cancelling';
  const assign = useAsksAds({ subAccountId: client.id }, t('agency.plan.changeTitle', { client: client.name, plan: planName }), t('agency.plan.assign'));
  const choose = () => {
    if (!planId) return;
    if (runs) {
      setChanging(true);
      return;
    }
    assign.start({
      tool: 'client-plans.assign',
      input: { subAccountId: client.id, clientPlanId: planId },
      done: () => t('agency.plan.assigned'),
      apply: (data) => {
        setLinks('paymentRequestUrl' in data && data.paymentRequestUrl ? [data.paymentRequestUrl] : []);
        setPlanId('');
      },
      refresh,
      undoable: false,
      manage: false,
    });
  };
  return (
    <div className="flex max-w-200 flex-col gap-6">
      <SettingsCard data-testid="client-plan">
        <div className="flex flex-col gap-4 p-6">
          <Loaded query={seats}>
            {(data) => (
              <>
                {data.subscription ? (
                  <div className="flex flex-wrap items-center gap-2 text-body">
                    <span className="text-body-medium text-text">{data.planName}</span>
                    {data.subscription.status === 'active' ? null : <Badge tone={data.subscription.status === 'trialing' ? 'success' : 'warning'}>{t(`agency.clients.billing.${data.subscription.status}` as MessageKey)}</Badge>}
                    <Amount value={data.subscription.price} />
                    {data.subscription.currentPeriodEnd && data.subscription.status !== 'past-due' ? <span className="text-small text-text-muted">{t('agency.plan.renews', { date: format.date(new Date(data.subscription.currentPeriodEnd)) })}</span> : null}
                    {data.subscription.cancelAt ? <span className="text-small text-danger">{t('agency.plan.endsOn', { date: format.date(new Date(data.subscription.cancelAt)) })}</span> : null}
                  </div>
                ) : (
                  <p className="text-body text-text-muted">{t('agency.plan.none')}</p>
                )}
                <div className="grid grid-cols-2 gap-3 text-body">
                  <span>
                    {t('agency.client.limits.users')}: {held(data.users)}
                    {data.seatsAtRenewal !== null ? <span className="ms-1 text-small text-text-muted">{t('agency.plan.seatsAtRenewal', { seats: data.seatsAtRenewal })}</span> : null}
                  </span>
                  <span>{t('agency.client.limits.contacts')}: {held(data.contacts)}</span>
                </div>
              </>
            )}
          </Loaded>
          <div className="flex flex-wrap items-end gap-2">
            <FieldRow label={current ? t('agency.plan.changeTo') : t('agency.plan.assign')} htmlFor="plan-pick" className="w-64">
              <Select value={planId} onValueChange={setPlanId}>
                <SelectTrigger id="plan-pick">
                  <SelectValue placeholder={t('agency.plan.pick')} />
                </SelectTrigger>
                <SelectContent>
                  {(plans.data?.plans ?? []).filter((p) => p.id !== current?.clientPlanId).map((p) => (
                    <SelectItem key={p.id} value={p.id}>
                      {p.name} · {format.micros(p.price.amountMicros, p.price.currency)}/{t(`agency.plans.per.${p.interval}`)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <Button variant="primary" disabled={!planId} onClick={choose} data-testid="plan-choose">
              {current ? t('agency.plan.change') : t('agency.plan.assign')}
            </Button>
          </div>
          {seats.data && !runs && planId !== current?.clientPlanId ? <PlanStart plan={picked} trialUsed={seats.data.trialUsed} /> : null}
          {planId && current?.status === 'cancelling' ? <p className="text-small text-text-secondary" data-testid="plan-ends-now">{t('agency.plan.endsNow', { plan: seats.data?.planName ?? '' })}</p> : null}
          {plans.data && plans.data.plans.length === 0 ? (
            <p className="text-small text-text-muted">
              {t('agency.plan.noPlans')} · <AppLink href="/agency/plans">{t('agency.nav.plans')}</AppLink>
            </p>
          ) : null}
          {links.length > 0 ? (
            <Notice
              tone="warning"
              title={t('agency.plan.moveLinkTitle')}
              data-testid="plan-links"
              description={
                <span className="flex flex-col gap-1">
                  {links.map((url) => (
                    <Mono key={url} className="break-all text-text">
                      {url}
                    </Mono>
                  ))}
                </span>
              }
              action={
                <Button size="sm" onClick={() => void navigator.clipboard.writeText(links.join('\n'))}>
                  {t('snapshots.copy')}
                </Button>
              }
            />
          ) : null}
          {current ? (
            <div className="flex flex-wrap gap-2 border-t border-border pt-3">
              {(unpaid || current.status === 'past-due') && links.length === 0 ? (
                <Button
                  onClick={() =>
                    void change({
                      tool: 'client-plans.restart',
                      input: { subAccountId: client.id, subscriptionId: current.id },
                      done: () => t('agency.plan.checkoutReady'),
                      apply: (data) => setLinks(data.paymentRequestUrl ? [data.paymentRequestUrl] : []),
                      refresh: [],
                      undoable: false,
                      manage: false,
                    })
                  }
                  data-testid="plan-link"
                >
                  {t('agency.plan.getLink')}
                </Button>
              ) : null}
              <Button onClick={() => setOverriding(true)}>{t('agency.plan.override')}</Button>
              {current.status === 'ended' ? null : (
                <Button onClick={() => setMoving(true)} data-testid="plan-move-open">
                  {t('agency.plan.move')}
                </Button>
              )}
              {current.cancelAt ? null : (
                <Button
                  variant="danger"
                  onClick={() =>
                    void change({
                      tool: 'client-plans.cancel',
                      input: { subAccountId: client.id, subscriptionId: current.id },
                      done: (data) => t(data.status !== 'ended' ? 'agency.plan.cancelled' : unpaid ? 'agency.plan.endedUnpaid' : 'agency.plan.ended'),
                      apply: (data) => (data.status === 'ended' ? setLinks([]) : undefined),
                      refresh,
                      undoable: !endsNow,
                      manage: false,
                    })
                  }
                  data-testid="plan-cancel"
                >
                  {t(endsNow ? 'agency.plan.cancelAtOnce' : 'agency.plan.cancel')}
                </Button>
              )}
            </div>
          ) : null}
        </div>
      </SettingsCard>
      {assign.dialog}
      {changing ? (
        <ChangeDialog
          client={client}
          planId={planId}
          planName={planName}
          onClose={() => setChanging(false)}
          onChanged={() => {
            setPlanId('');
            api.cache.invalidate(...refresh);
          }}
        />
      ) : null}
      {moving && current ? (
        <MoveDialog
          subscription={current}
          onClose={() => setMoving(false)}
          onMoved={(urls) => {
            setLinks(urls);
            api.cache.invalidate(...refresh);
          }}
        />
      ) : null}
      <FormDialog
        open={overriding}
        onClose={() => setOverriding(false)}
        testId="price-override"
        title={t('agency.plan.override')}
        description={t('agency.plan.overrideDescription')}
        submit={price === null ? t('agency.plan.overrideClear') : t('wallet.save')}
        fields={['price']}
        onSubmit={async () => {
          try {
            await api.change('client-plans.price-override.set', { subAccountId: client.id, price: price === null ? null : { amountMicros: price, currency: current?.price.currency ?? 'USD' } });
            api.cache.invalidate(...refresh);
            toast({ message: t('agency.client.saved') });
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <FieldRow label={t('agency.plan.price')} htmlFor="override-price" error={error?.fieldMessage('price') ?? null}>
            <MoneyInput id="override-price" value={price} onChange={setPrice} currency={current?.price.currency ?? 'USD'} />
          </FieldRow>
        )}
      </FormDialog>
    </div>
  );
}

function Term({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex justify-between gap-6">
      <dt className="shrink-0 text-text-muted">{label}</dt>
      <dd className="text-end">{children}</dd>
    </div>
  );
}

function ChangeDialog({ client, planId, planName, onClose, onChanged }: { client: ClientDetails; planId: string; planName: string; onClose: () => void; onChanged: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const move = { subAccountId: client.id, clientPlanId: planId };
  const preview = useToolQuery('client-plans.change.preview', move);
  const { quote, renewal, switchedOff } = preview.data ?? {};
  const [asked, setAsked] = useState<{ unsaid: boolean } | null>(null);
  const ads = useRunningAds(asked !== null || switchedOff?.includes('marketing') === true, { subAccountId: client.id });
  const due = quote?.dueNow.amountMicros ?? 0;
  const amount = format.micros(Math.abs(due), quote?.dueNow.currency ?? 'USD');
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="plan-change"
      title={t('agency.plan.changeTitle', { client: client.name, plan: planName })}
      submit={t(due > 0 ? 'agency.plan.changeCharge' : due < 0 ? 'agency.plan.changeCredit' : 'agency.plan.change', { amount })}
      disabled={!quote || ads.loading}
      fields={asked?.unsaid && ads.list.length > 0 ? ['runningAds'] : []}
      onSubmit={async () => {
        try {
          await api.change('client-plans.change', { ...move, ...(quote ? { quote } : {}), ...ads.answer });
          onChanged();
          toast({ message: t('agency.plan.changed') });
          return null;
        } catch (caught) {
          api.cache.invalidate('client-plans.change.preview');
          ads.refresh();
          const refused = errorOf(caught);
          if (refused.fieldMessage('runningAds') !== null) setAsked({ unsaid: !ads.answer.runningAds });
          return refused;
        }
      }}
    >
      {() => (
        <>
          <Loaded query={preview}>
            {() => (
              <dl className="flex flex-col gap-2 text-body" data-testid="plan-change-terms">
                <Term label={t(due < 0 ? 'agency.plan.creditNow' : 'agency.plan.dueNow')}>
                  <span className="text-body-medium text-text">{amount}</span>
                </Term>
                {renewal ? (
                  <Term label={renewal.at ? t('agency.plan.from', { date: format.date(new Date(renewal.at)) }) : t('agency.plan.price')}>
                    {format.micros(renewal.price.amountMicros, renewal.price.currency)}/{t(`agency.plans.per.${renewal.interval}`)}
                  </Term>
                ) : null}
                {switchedOff?.length ? <Term label={t('agency.plan.switchesOff')}>{switchedOff.map((module) => t(featureLabel(module))).join(', ')}</Term> : null}
              </dl>
            )}
          </Loaded>
          <RunningAds ads={ads} />
        </>
      )}
    </FormDialog>
  );
}

function MoveDialog({ subscription, onClose, onMoved }: { subscription: Subscription; onClose: () => void; onMoved: (urls: string[]) => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const accounts = useToolQuery('payments.accounts.list', {});
  const own = (accounts.data?.accounts ?? []).filter((a) => a.subAccountId === null);
  const choices = own.filter((a) => a.id !== subscription.paymentAccountId);
  const now = own.find((a) => a.id === subscription.paymentAccountId);
  const [target, setTarget] = useState('');
  const label = paymentAccountNames(own);
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="plan-move"
      title={t('agency.plan.move')}
      description={t('agency.plan.moveDescription')}
      submit={t('agency.plan.moveSubmit')}
      disabled={!target}
      fields={['paymentAccountId']}
      onSubmit={async () => {
        try {
          const { data } = await api.change('client-plans.subscriptions.move', { subscriptionIds: [subscription.id], paymentAccountId: target });
          onMoved(data.paymentRequests.map((r) => r.url));
          toast({ message: t('agency.plan.moved') });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          {now ? <p className="text-body text-text-secondary">{t('agency.plan.moveFrom', { account: label(now) })}</p> : null}
          <FieldRow label={t('agency.plan.moveTo')} htmlFor="plan-move-to" error={error?.fieldMessage('paymentAccountId') ?? null}>
            <Select value={target} onValueChange={setTarget} disabled={choices.length === 0}>
              <SelectTrigger id="plan-move-to">
                <SelectValue placeholder={choices.length === 0 ? t('agency.plan.moveNone') : t('agency.plan.moveChoose')} />
              </SelectTrigger>
              <SelectContent>
                {choices.map((a) => (
                  <SelectItem key={a.id} value={a.id} disabled={!a.canTakePayments}>
                    {label(a)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}
