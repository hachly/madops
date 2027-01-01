// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, EmptyState, FieldRow, Icon, Input, Mono, Sheet, SheetContent } from '@mados/ui';
import { Plus, Webhook } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../settings/section.tsx';
import { errorOf, FormDialog, Loaded, SecretOnce } from './parts.tsx';
import { usePagedList } from '../shared/pages.tsx';

interface Subscription {
  id: string;
  appId: string;
  events: string[];
  url: string;
  version: string;
  status: 'active' | 'failing';
}

const EVENTS = [
  'contact.created',
  'contact.updated',
  'contact.deleted',
  'opportunity.created',
  'opportunity.stage.changed',
  'task.created',
  'task.completed',
  'message.received',
  'message.sent',
  'appointment.booked',
  'appointment.cancelled',
  'appointment.rescheduled',
  'appointment.status-changed',
  'invoice.paid',
  'payment.received',
  'form.submitted',
] as const;

const READS = ['webhooks.subscriptions.list'] as const;
const RESULT_TONE = { delivered: 'success', failed: 'danger', 'timed-out': 'warning' } as const;
const eventWords = (event: string) => `webhooks.event.${event}` as MessageKey;

export function WebhooksSection() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const subscriptions = useToolQuery('webhooks.subscriptions.list', {});
  const apps = useToolQuery('apps.list', {});
  const [adding, setAdding] = useState(false);
  const [secret, setSecret] = useState<string | null>(null);
  const [open, setOpen] = useState<Subscription | null>(null);
  const appName = (id: string) => apps.data?.apps.find((a) => a.id === id)?.name ?? null;
  return (
    <SettingsSection width="form" data-testid="settings-webhooks">
      <SectionHeader
        title={t('settings.section.webhooks')}
        actions={
          <Button variant="primary" onClick={() => setAdding(true)} data-testid="webhook-add-open">
            <Icon icon={Plus} size="sm" />
            {t('webhooks.add')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {secret ? <SecretOnce title={t('webhooks.secretTitle')} value={secret} testId="webhook-secret" /> : null}
      <Loaded query={subscriptions} rows={3}>
        {(data) =>
          data.subscriptions.length === 0 ? (
            <SettingsCard>
              <EmptyState icon={Webhook} title={t('webhooks.empty')} />
            </SettingsCard>
          ) : (
            <ul className="flex flex-col gap-6" data-testid="webhooks">
              {data.subscriptions.map((s) => (
                <li key={s.id} data-testid="webhook" data-url={s.url} data-status={s.status}>
                  <SettingsCard
                    title={
                      <span className="inline-flex flex-wrap items-center gap-2">
                        {appName(s.appId) ?? t('webhooks.addedHere')}
                        {s.status === 'failing' ? <Badge tone="danger">{t('webhooks.failing')}</Badge> : null}
                      </span>
                    }
                    aside={
                      <>
                        {s.status === 'failing' ? (
                          <Button
                            size="sm"
                            variant="primary"
                            onClick={() => void change({ tool: 'webhooks.subscriptions.resume', input: { id: s.id }, refresh: [...READS, 'webhooks.deliveries.list'], done: () => t('webhooks.resumed') })}
                            data-testid="webhook-resume"
                          >
                            {t('webhooks.resume')}
                          </Button>
                        ) : null}
                        <Button size="sm" variant="ghost" onClick={() => setOpen(s)} data-testid="webhook-deliveries-open">
                          {t('webhooks.deliveries')}
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => void change({ tool: 'webhooks.subscriptions.delete', input: { id: s.id }, refresh: READS, done: () => t('webhooks.deleted') })}
                          data-testid="webhook-delete"
                        >
                          {t('webhooks.delete')}
                        </Button>
                      </>
                    }
                  >
                    <div className="flex flex-col gap-3 px-6 py-4">
                      <Mono className="break-all text-text">{s.url}</Mono>
                      <ul className="flex flex-wrap gap-1">
                        {s.events.map((e) => (
                          <li key={e}>
                            <Badge>{t(eventWords(e))}</Badge>
                          </li>
                        ))}
                      </ul>
                      <p className="text-small text-text-muted">{t('webhooks.version', { version: s.version })}</p>
                    </div>
                  </SettingsCard>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
      {adding ? (
        <AddDialog
          onClose={() => setAdding(false)}
          onAdded={(value) => {
            setSecret(value);
            setAdding(false);
          }}
        />
      ) : null}
      <DeliveriesSheet subscription={open} onClose={() => setOpen(null)} />
    </SettingsSection>
  );
}

function AddDialog({ onClose, onAdded }: { onClose: () => void; onAdded: (secret: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [url, setUrl] = useState('');
  const [events, setEvents] = useState<string[]>([]);
  const toggle = (event: string, on: boolean) => setEvents((all) => (on ? [...all, event] : all.filter((e) => e !== event)));
  return (
    <FormDialog
      open
      onClose={onClose}
      testId="webhook-add"
      title={t('webhooks.add')}
      submit={t('webhooks.addSubmit')}
      disabled={!url.trim() || events.length === 0}
      fields={['url', 'events']}
      onSubmit={async () => {
        try {
          const { data } = await api.change('webhooks.subscriptions.create', { url: url.trim(), events: EVENTS.filter((e) => events.includes(e)) });
          api.cache.invalidate(...READS);
          onAdded(data.signingSecret);
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('webhooks.url')} htmlFor="webhook-url" error={error?.fieldMessage('url') ?? null}>
            <Input id="webhook-url" type="url" inputMode="url" autoFocus placeholder={t('webhooks.urlPlaceholder')} value={url} onChange={(e) => setUrl(e.target.value)} />
          </FieldRow>
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1 text-small-medium text-text-secondary">{t('webhooks.events')}</legend>
            <div className="grid max-h-64 grid-cols-1 gap-x-4 gap-y-2 overflow-y-auto rounded-md border border-border p-3 sm:grid-cols-2" data-testid="webhook-events">
              {EVENTS.map((e) => (
                <label key={e} className="flex items-center gap-2 text-body text-text">
                  <Checkbox checked={events.includes(e)} onCheckedChange={(on) => toggle(e, on === true)} data-event={e} />
                  {t(eventWords(e))}
                </label>
              ))}
            </div>
            {error?.fieldMessage('events') ? <p className="text-small text-danger">{error.fieldMessage('events')}</p> : null}
          </fieldset>
        </>
      )}
    </FormDialog>
  );
}

function DeliveriesSheet({ subscription, onClose }: { subscription: Subscription | null; onClose: () => void }) {
  const { t, format } = useApp();
  const deliveries = usePagedList('webhooks.deliveries.list', subscription ? { subscriptionId: subscription.id, limit: 50 } : null);
  return (
    <Sheet
      open={subscription !== null}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <SheetContent title={t('webhooks.deliveries')} description={subscription?.url ?? ''} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="webhook-deliveries">
        <Loaded query={deliveries} rows={4}>
          {(data) =>
            data.deliveries.length === 0 ? (
              <EmptyState icon={Webhook} title={t('webhooks.noDeliveries')} />
            ) : (
              <div className="flex flex-col gap-3">
                <ul className="flex flex-col divide-y divide-border" data-testid="webhook-delivery-list">
                  {data.deliveries.map((d) => (
                    <li key={d.id} className="flex items-start justify-between gap-3 py-2" data-testid="webhook-delivery" data-result={d.result}>
                      <span className="flex min-w-0 flex-col gap-0.5">
                        <span className="text-body text-text">{t(eventWords(d.event))}</span>
                        <span className="text-small text-text-muted">
                          {t('webhooks.attempt', { n: format.number(d.attempt) })} · <Mono>{format.dateTime(new Date(d.at))}</Mono>
                        </span>
                      </span>
                      <span className="flex shrink-0 items-center gap-2">
                        <Badge tone={RESULT_TONE[d.result]}>{t(`webhooks.result.${d.result}` as MessageKey)}</Badge>
                        {d.status !== null ? <Mono className="text-text-muted">{d.status}</Mono> : null}
                      </span>
                    </li>
                  ))}
                </ul>
                {deliveries.pager}
              </div>
            )
          }
        </Loaded>
      </SheetContent>
    </Sheet>
  );
}
