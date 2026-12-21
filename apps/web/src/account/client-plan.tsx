// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, FieldRow, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { SettingsCard } from '../settings/section.tsx';
import { MoneyInput } from '../shared/money-input.tsx';
import { useToast } from '../shell/toasts.tsx';
import type { ClientDetails } from './client-parts.ts';
import { Amount, AppLink, errorOf, FormDialog, Loaded, type Money } from './parts.tsx';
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
  const [link, setLink] = useState<string | null>(null);
  const [moving, setMoving] = useState(false);
  const [moveLinks, setMoveLinks] = useState<string[]>([]);
  const current = seats.data?.subscription ?? null;
  const planName = (id: string | null) => plans.data?.plans.find((p) => p.id === id)?.name ?? '';
  const refresh = ['client-plans.seats.get', 'clients.get', 'clients.list'] as const;
  const choose = async () => {
    if (!planId) return;
    try {
      if (current) {
        const { data } = await api.change('client-plans.change', { subAccountId: client.id, clientPlanId: planId });
        toast({ message: t('agency.plan.changed', { proration: format.micros(data.proration.amountMicros, data.proration.currency) }) });
      } else {
        const { data } = await api.change('client-plans.assign', { subAccountId: client.id, clientPlanId: planId });
        setLink(data.paymentRequestUrl);
        toast({ message: t('agency.plan.assigned') });
      }
      api.cache.invalidate(...refresh);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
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
                    <span className="text-body-medium text-text">{planName(data.subscription.clientPlanId)}</span>
                    {data.subscription.status === 'active' ? null : <Badge tone={data.subscription.status === 'trialing' ? 'success' : 'warning'}>{data.subscription.status}</Badge>}
                    <Amount value={data.subscription.price} />
                    {data.subscription.currentPeriodEnd ? <span className="text-small text-text-muted">{t('agency.plan.renews', { date: format.date(new Date(data.subscription.currentPeriodEnd)) })}</span> : null}
                    {data.subscription.cancelAt ? <span className="text-small text-danger">{t('agency.plan.endsOn', { date: format.date(new Date(data.subscription.cancelAt)) })}</span> : null}
                  </div>
                ) : (
                  <p className="text-body text-text-muted">{t('agency.plan.none')}</p>
                )}
                <div className="grid grid-cols-2 gap-3 text-body">
                  <span>
                    {t('agency.plan.users', { used: data.users.used, limit: data.users.limit === null ? '∞' : data.users.limit })}
                    {data.seatsAtRenewal !== null ? <span className="ms-1 text-small text-text-muted">{t('agency.plan.seatsAtRenewal', { seats: data.seatsAtRenewal })}</span> : null}
                  </span>
                  <span>{t('agency.plan.contacts', { used: format.number(data.contacts.used), limit: data.contacts.limit === null ? '∞' : format.number(data.contacts.limit) })}</span>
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
            <Button variant="primary" disabled={!planId} onClick={() => void choose()} data-testid="plan-choose">
              {current ? t('agency.plan.change') : t('agency.plan.assign')}
            </Button>
          </div>
          {plans.data && plans.data.plans.length === 0 ? (
            <p className="text-small text-text-muted">
              {t('agency.plan.noPlans')} <AppLink href="/agency/plans">{t('agency.nav.plans')}</AppLink>
            </p>
          ) : null}
          {link ? <Notice title={t('agency.plan.linkTitle')} description={link} data-testid="payment-request" /> : null}
          {moveLinks.length > 0 ? (
            <Notice
              tone="warning"
              title={t('agency.plan.moveLinkTitle')}
              data-testid="plan-move-links"
              description={
                <span className="flex flex-col gap-1">
                  {moveLinks.map((url) => (
                    <Mono key={url} className="break-all text-text">
                      {url}
                    </Mono>
                  ))}
                </span>
              }
              action={
                <Button size="sm" onClick={() => void navigator.clipboard.writeText(moveLinks.join('\n'))}>
                  {t('snapshots.copy')}
                </Button>
              }
            />
          ) : null}
          {current ? (
            <div className="flex flex-wrap gap-2 border-t border-border pt-3">
              <Button onClick={() => setOverriding(true)}>{t('agency.plan.override')}</Button>
              {current.status === 'ended' ? null : (
                <Button onClick={() => setMoving(true)} data-testid="plan-move-open">
                  {t('agency.plan.move')}
                </Button>
              )}
              {current.cancelAt ? null : (
                <Button variant="danger" onClick={() => void change({ tool: 'client-plans.cancel', input: { subAccountId: client.id }, done: () => t('agency.plan.cancelled'), refresh, manage: false })}>
                  {t('agency.plan.cancel')}
                </Button>
              )}
            </div>
          ) : null}
        </div>
      </SettingsCard>
      {moving && current ? (
        <MoveDialog
          subscription={current}
          onClose={() => setMoving(false)}
          onMoved={(urls) => {
            setMoveLinks(urls);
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
