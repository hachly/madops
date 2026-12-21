// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FileDrop, Icon, Input, Notice, Switch } from '@mados/ui';
import { CalendarDays, Download, FileText, Receipt } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, fileToBase64, useAct, useMoney } from '../../money/common.tsx';
import { writeMemberSession } from '../../api/member-session.ts';
import { MemberRead, MemberTitle, PortalLink, useSlug } from './parts.tsx';
import { deviceTimeZone } from '../../i18n/format.ts';
import { ZonePicker } from '../../shared/zone-picker.tsx';

interface MemberEvent {
  id: string;
  name: string;
  description: string;
  status: 'scheduled' | 'cancelled';
  location: { kind: 'live' } | { kind: 'venue'; venue: string };
  next: { startsAt: string; local: string; joinable: boolean } | null;
  liveSession: { id: string; title: string; recording: boolean } | null;
}

export function MemberEventsScreen() {
  const { t } = useApp();
  const act = useAct();
  const list = useToolQuery('memberships.events.list', {});
  const rsvp = (e: MemberEvent, answer: 'going' | 'not-going') => void act({ tool: 'memberships.events.rsvp', input: { id: e.id, answer, reminders: true }, done: () => t(`portal.m.rsvp.${answer}` as MessageKey), refresh: ['memberships.events.list'], undoable: false });
  return (
    <div data-testid="member-events">
      <MemberTitle title={t('portal.portalPart.events')} />
      <MemberRead query={list} empty={(d) => d.events.length === 0} icon={CalendarDays} emptyTitle={t('portal.m.noEvents')}>
        {(d) => (
          <ul className="flex flex-col gap-3">
            {d.events.map((e) => (
              <li key={e.id} className="flex flex-col gap-2 rounded-md border border-border bg-surface p-4" data-testid="member-event">
                <span className="text-body-medium text-text">{e.name}</span>
                {e.next ? <span className="text-body text-text-secondary">{e.next.local}</span> : null}
                <span className="text-small text-text-muted">{e.location.kind === 'live' ? t('portal.event.live') : e.location.venue}</span>
                {e.description ? <p className="text-body text-text-muted">{e.description}</p> : null}
                <div className="flex flex-wrap gap-2">
                  <Button size="sm" variant="primary" onClick={() => rsvp(e, 'going')} data-testid="member-event-going">
                    {t('portal.m.going')}
                  </Button>
                  <Button size="sm" onClick={() => rsvp(e, 'not-going')}>
                    {t('portal.m.notGoing')}
                  </Button>
                  {e.liveSession ? (
                    <PortalLink to={`live/${e.liveSession.id}`} className="inline-flex h-control items-center gap-2 rounded-md bg-accent px-3 text-body-medium text-accent-text" testId="member-event-live">
                      {t('portal.m.live.join')}
                    </PortalLink>
                  ) : e.location.kind === 'live' && e.next?.joinable ? (
                    <Badge tone="danger">{t('portal.m.startingSoon')}</Badge>
                  ) : null}
                </div>
              </li>
            ))}
          </ul>
        )}
      </MemberRead>
    </div>
  );
}

export function MemberBillingScreen() {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const billing = useToolQuery('memberships.portal.invoices.list', {});
  const catalogue = useToolQuery('memberships.catalogue.list', { surface: 'web' });
  const refresh = ['memberships.portal.invoices.list'] as const;
  return (
    <div className="flex flex-col gap-4" data-testid="member-billing">
      <MemberTitle title={t('portal.m.billing')} />
      <MemberRead query={billing} empty={(b) => b.invoices.length + b.estimates.length + b.subscriptions.length === 0} icon={Receipt} emptyTitle={t('portal.m.noBilling')}>
        {(b) => (
          <>
            {b.subscriptions.length ? (
              <Card title={t('portal.m.subscriptions')}>
                <ul className="flex flex-col">
                  {b.subscriptions.map((s) => {
                    const plans = catalogue.data?.offers.find((o) => o.id === s.offerId)?.plans.filter((p) => p.id !== s.planId) ?? [];
                    return (
                      <li key={s.id} className="flex flex-col gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-subscription">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="min-w-0 flex-1 text-body-medium text-text">{s.name}</span>
                          {s.cancelAtPeriodEnd ? <Badge tone="warning">{t('portal.m.ending')}</Badge> : s.status !== 'active' ? <Badge tone="warning">{s.status}</Badge> : null}
                        </div>
                        {s.currentPeriodEnd ? <span className="text-small text-text-muted">{t(s.cancelAtPeriodEnd ? 'portal.m.endsOn' : 'portal.m.renewsOn', { date: format.date(new Date(s.currentPeriodEnd)) })}</span> : null}
                        {s.switching ? <span className="text-small text-text-muted">{t('portal.m.switching', { name: s.switching.name, date: format.date(new Date(s.switching.at)) })}</span> : null}
                        <div className="flex flex-wrap gap-2">
                          {plans.map((p) => (
                            <Button key={p.id} size="sm" onClick={() => void act({ tool: 'memberships.portal.subscriptions.switch', input: { id: s.id, planId: p.id }, done: () => t('portal.m.switched'), refresh, undoable: false })}>
                              {t('portal.m.switchTo', { name: p.name, price: money(p.amount) })}
                            </Button>
                          ))}
                          {s.mayCancel && !s.cancelAtPeriodEnd ? (
                            <Button size="sm" variant="danger" onClick={() => void act({ tool: 'memberships.portal.subscriptions.cancel', input: { id: s.id }, done: () => t('portal.m.cancelled'), refresh, undoable: false })} data-testid="member-subscription-cancel">
                              {t('portal.m.cancel')}
                            </Button>
                          ) : null}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              </Card>
            ) : null}
            {b.invoices.length ? (
              <Card title={t('portal.m.invoices')}>
                <ul className="flex flex-col">
                  {b.invoices.map((i) => (
                    <li key={i.id} className="flex flex-wrap items-center gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-invoice">
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="text-body-medium text-text">{i.number}</span>
                        <span className="text-small text-text-muted">{t('portal.m.due', { date: format.date(new Date(`${i.dueOn}T12:00:00`)) })}</span>
                      </span>
                      <span className="font-mono text-mono-small text-text">{money(i.amountDue.amountMicros > 0 ? i.amountDue : i.total)}</span>
                      {i.payUrl && i.amountDue.amountMicros > 0 ? (
                        <Button size="sm" variant="primary" asChild>
                          <a href={i.payUrl} data-testid="member-invoice-pay">
                            {t('portal.m.pay')}
                          </a>
                        </Button>
                      ) : (
                        <Badge tone="success">{t('portal.m.paid')}</Badge>
                      )}
                    </li>
                  ))}
                </ul>
              </Card>
            ) : null}
            {b.estimates.length ? (
              <Card title={t('portal.m.estimates')}>
                <ul className="flex flex-col">
                  {b.estimates.map((e) => (
                    <li key={e.id} className="flex flex-wrap items-center gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-estimate">
                      <span className="min-w-0 flex-1 text-body-medium text-text">{e.number}</span>
                      <span className="font-mono text-mono-small text-text">{money(e.total)}</span>
                      {e.status === 'sent' ? (
                        <>
                          <Button size="sm" onClick={() => void act({ tool: 'memberships.portal.estimates.decide', input: { id: e.id, decision: 'decline' }, done: () => t('portal.m.declined'), refresh, undoable: false })}>
                            {t('portal.erasure.decline')}
                          </Button>
                          <Button size="sm" variant="primary" onClick={() => void act({ tool: 'memberships.portal.estimates.decide', input: { id: e.id, decision: 'accept' }, done: () => t('portal.m.accepted'), refresh, undoable: false })} data-testid="member-estimate-accept">
                            {t('portal.m.accept')}
                          </Button>
                        </>
                      ) : (
                        <Badge>{e.status}</Badge>
                      )}
                    </li>
                  ))}
                </ul>
              </Card>
            ) : null}
          </>
        )}
      </MemberRead>
    </div>
  );
}

export function MemberFilesScreen() {
  const { t } = useApp();
  const api = useApi();
  const list = useToolQuery('memberships.portal.files.list', {});
  const [problem, setProblem] = useState<string | null>(null);
  const [sent, setSent] = useState<string | null>(null);
  const open = async (fileId: string) => {
    try {
      const link = await api.call('memberships.portal.files.link', { fileId });
      window.open(link.url, '_blank', 'noopener');
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  const upload = async (picked: File[]) => {
    setProblem(null);
    for (const file of picked) {
      try {
        await api.change('memberships.portal.files.upload', { name: file.name, contentType: file.type, contentBase64: await fileToBase64(file) });
        setSent(file.name);
      } catch (caught) {
        setProblem(errorOf(caught).message);
      }
    }
  };
  return (
    <div className="flex flex-col gap-4" data-testid="member-files">
      <MemberTitle title={t('portal.portalPart.files')} />
      {problem ? <Notice tone="danger" title={problem} /> : null}
      {sent ? <Notice tone="success" title={t('portal.m.uploaded', { name: sent })} /> : null}
      <FileDrop multiple onFiles={(picked) => void upload(picked)} text={{ choose: t('portal.m.upload') }} />
      <MemberRead query={list} empty={(d) => d.files.length === 0} icon={FileText} emptyTitle={t('portal.m.noFiles')}>
        {(d) => (
          <ul className="flex flex-col gap-2">
            {d.files.map((f) => (
              <li key={f.id}>
                <button type="button" className="flex w-full items-center gap-3 rounded-md border border-border bg-surface p-4 text-start hover:bg-hover" onClick={() => void open(f.id)} data-testid="member-file">
                  <Icon icon={Download} size="sm" className="text-text-muted" />
                  <span className="min-w-0 flex-1 truncate text-body text-text">{f.name}</span>
                  {f.folder ? <span className="text-small text-text-muted">{f.folder}</span> : null}
                </button>
              </li>
            ))}
          </ul>
        )}
      </MemberRead>
    </div>
  );
}

export function MemberProfileScreen() {
  const { t } = useApp();
  const act = useAct();
  const profile = useToolQuery('memberships.portal.profile.get', {});
  const [zone, setZone] = useState<string | null>(null);
  const p = profile.data;
  const shownZone = zone ?? p?.timeZone ?? deviceTimeZone();
  return (
    <div className="flex flex-col gap-4" data-testid="member-profile">
      <MemberTitle title={t('portal.m.profile')} />
      {p ? (
        <Card>
          <div className="flex flex-col gap-4 p-4">
            <div className="flex flex-col gap-1 text-small text-text-muted">
              <label htmlFor="member-zone">{t('portal.m.timeZone')}</label>
              <div className="flex gap-2">
                <ZonePicker id="member-zone" className="min-w-0 flex-1" value={shownZone} onChange={setZone} label={t('portal.m.timeZone')} testId="member-zone" />
                <Button
                  onClick={() => void act({ tool: 'memberships.portal.profile.update', input: { timeZone: shownZone }, done: () => t('portal.m.saved'), refresh: ['memberships.portal.profile.get', 'memberships.events.list'] })}
                  disabled={shownZone === p.timeZone}
                  data-testid="member-zone-save"
                >
                  {t('portal.save')}
                </Button>
              </div>
            </div>
            <label htmlFor="member-mature" className="flex items-center justify-between gap-3 text-body text-text">
              {t('portal.m.showMature')}
              <Switch id="member-mature" checked={p.showMature} onCheckedChange={(on) => void act({ tool: 'memberships.portal.profile.update', input: { showMature: on }, done: () => t('portal.m.saved'), refresh: ['memberships.portal.profile.get'] })} />
            </label>
          </div>
        </Card>
      ) : null}
      <DeleteAccount />
    </div>
  );
}

function DeleteAccount() {
  const { t } = useApp();
  const api = useApi();
  const slug = useSlug();
  const [open, setOpen] = useState(false);
  const [password, setPassword] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string[] | null>(null);
  const preview = useToolQuery('memberships.members.delete-self.preview', open ? {} : null);
  const remove = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const { data } = await api.change('memberships.members.delete-self', { password });
      setDone(data.kept);
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  if (done)
    return (
      <Notice
        tone="success"
        title={t('portal.m.delete.done')}
        description={done.join(' ')}
        action={
          <Button
            onClick={() => {
              writeMemberSession(slug, null);
              window.location.assign(`/portal/${slug}/sign-in`);
            }}
            data-testid="member-delete-finish"
          >
            {t('portal.m.delete.finish')}
          </Button>
        }
        data-testid="member-deleted"
      />
    );
  return (
    <Card title={t('portal.m.delete.title')}>
      <div className="flex flex-col gap-3 p-4">
        <p className="text-body text-text-muted">{t('portal.m.delete.hint')}</p>
        {open ? (
          <>
            {preview.data?.ending.length ? (
              <Notice
                tone="warning"
                title={t('portal.m.delete.ending')}
                description={preview.data.ending.map((e) => e.offerName ?? t('portal.m.subscriptions')).join(', ')}
                data-testid="member-delete-ending"
              />
            ) : null}
            {preview.data?.kept.length ? (
              <ul className="flex list-disc flex-col gap-1 ps-5 text-small text-text-muted">
                {preview.data.kept.map((k) => (
                  <li key={k}>{k}</li>
                ))}
              </ul>
            ) : null}
            {problem ? <Notice tone="danger" title={problem} /> : null}
            <form
              className="flex flex-col gap-2 sm:flex-row sm:items-end"
              onSubmit={(e) => {
                e.preventDefault();
                void remove();
              }}
            >
              <label className="flex flex-1 flex-col gap-1 text-small text-text-muted" htmlFor="member-delete-password">
                {t('portal.m.delete.password')}
                <Input id="member-delete-password" type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} data-testid="member-delete-password" />
              </label>
              <Button type="submit" variant="danger" disabled={!password || busy} data-testid="member-delete-confirm">
                {t('portal.m.delete.confirm')}
              </Button>
            </form>
          </>
        ) : (
          <Button variant="danger" className="self-start" onClick={() => setOpen(true)} data-testid="member-delete">
            {t('portal.m.delete.start')}
          </Button>
        )}
      </div>
    </Card>
  );
}
