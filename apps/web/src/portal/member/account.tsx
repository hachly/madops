// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FileDrop, Icon, Input, Notice, Switch } from '@mados/ui';
import { CalendarDays, Download, FileText, Receipt } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, fileToBase64, useAct, useLocalDate, useMoney } from '../../money/common.tsx';
import { ConfirmDialog } from '../../money/payments/list-parts.tsx';
import { downloadPdf } from '../../money/payments/prose.ts';
import { subscriptionStatus, TONE } from '../../money/payments/types.ts';
import { writeMemberSession } from '../../api/member-session.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { MemberRead, MemberTitle, PortalLink, useSlug } from './parts.tsx';
import { usePlanPrice } from '../common.tsx';
import { useVisitWords } from '../../shared/visits.tsx';
import { ZonePicker } from '../../shared/zone-picker.tsx';

interface MemberEvent {
  id: string;
  name: string;
  description: string;
  status: 'scheduled' | 'cancelled';
  location: { kind: 'live' } | { kind: 'venue'; venue: string };
  next: { startsAt: string; joinable: boolean } | null;
  answer: 'going' | 'maybe' | 'not-going' | null;
  liveSession: { id: string; title: string; recording: boolean } | null;
}

export function MemberEventsScreen() {
  const { t, format } = useApp();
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
                {e.next ? <span className="text-body text-text-secondary">{format.when(new Date(e.next.startsAt))}</span> : null}
                <span className="text-small text-text-muted">{e.location.kind === 'live' ? t('portal.event.live') : e.location.venue}</span>
                {e.description ? <p className="text-body text-text-muted">{e.description}</p> : null}
                <div className="flex flex-wrap gap-2">
                  <Button size="sm" variant={e.answer === 'going' ? 'primary' : 'secondary'} aria-pressed={e.answer === 'going'} onClick={() => rsvp(e, 'going')} data-testid="member-event-going">
                    {t('portal.m.going')}
                  </Button>
                  <Button size="sm" variant={e.answer === 'not-going' ? 'primary' : 'secondary'} aria-pressed={e.answer === 'not-going'} onClick={() => rsvp(e, 'not-going')} data-testid="member-event-not-going">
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

type Billing = ToolOutput<'memberships.portal.invoices.list'>;

const free = (b: Billing) => b.purchases.filter((p) => !b.payments.some((paid) => paid.orderId === p.id));

const INVOICE_WORDS: Record<string, string> = { void: 'cancelled', sent: 'unpaid' };

export function MemberInvoices({ title, invoices }: { title: string; invoices: Billing['invoices'] }) {
  const { t, format } = useApp();
  const money = useMoney();
  return (
    <Card title={title}>
      <ul className="flex flex-col">
        {invoices.map((i) => (
          <li key={i.id} className="flex flex-wrap items-center gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-invoice">
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="text-body-medium text-text">{i.number}</span>
              {i.payUrl ? <span className="text-small text-text-muted">{t('portal.m.due', { date: format.calendarDate(new Date(`${i.dueOn}T00:00:00Z`)) })}</span> : null}
            </span>
            <span className="font-mono text-mono-small text-text">{money(i.amountDue.amountMicros > 0 ? i.amountDue : i.total)}</span>
            {i.payUrl && i.amountDue.amountMicros > 0 ? (
              <Button size="sm" variant="primary" asChild>
                <a href={i.payUrl} data-testid="member-invoice-pay">
                  {t('portal.m.pay')}
                </a>
              </Button>
            ) : (
              <Badge tone={i.status === 'paid' ? 'success' : 'neutral'}>{t(`money.status.${INVOICE_WORDS[i.status] ?? i.status}` as MessageKey)}</Badge>
            )}
          </li>
        ))}
      </ul>
    </Card>
  );
}

export function MemberBillingScreen() {
  const { t, format } = useApp();
  const act = useAct();
  const api = useApi();
  const money = useMoney();
  const localDate = useLocalDate();
  const priceOf = usePlanPrice();
  const billing = useToolQuery('memberships.portal.invoices.list', {});
  const catalogue = useToolQuery('memberships.catalogue.list', { surface: 'web' });
  const refresh = ['memberships.portal.invoices.list'] as const;
  const [cancelling, setCancelling] = useState<{ id: string; name: string; until: string | null } | null>(null);
  const [resuming, setResuming] = useState<string | null>(null);
  const paused = billing.data?.subscriptions.find((s) => s.id === resuming);
  const charge = paused?.resumeCharge?.total;
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const reread = () => {
    api.cache.invalidate(...refresh, 'memberships.catalogue.list');
    return false;
  };
  const resume = async (id: string, confirmTotal?: typeof charge) => {
    setBusy(true);
    const done = await act({ tool: 'memberships.portal.subscriptions.resume', input: { id, ...(confirmTotal ? { confirmTotal } : {}) }, done: () => t('money.subscription.resumed'), refresh, undoable: false, onError: reread });
    setBusy(false);
    if (done) setResuming(null);
  };
  const cancel = async () => {
    if (!cancelling) return;
    setBusy(true);
    const done = await act({ tool: 'memberships.portal.subscriptions.cancel', input: { id: cancelling.id }, done: () => t('portal.m.cancelled'), refresh, undoable: false });
    setBusy(false);
    if (done) setCancelling(null);
  };
  const opening = async (work: () => Promise<void>) => {
    setBusy(true);
    setProblem(null);
    try {
      await work();
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  const changeCard = (id: string) => opening(async () => window.location.assign((await api.change('memberships.portal.subscriptions.change-card', { id })).data.url));
  const receipt = (paymentId: string) =>
    opening(async () => {
      const got = await api.call('payments.receipts.get', { paymentId });
      downloadPdf(got.pdfBase64, got.title);
    });
  return (
    <div className="flex flex-col gap-4" data-testid="member-billing">
      <MemberTitle title={t('portal.m.billing')} />
      {problem ? <Notice tone="danger" title={problem} /> : null}
      <MemberRead query={billing} empty={(b) => b.invoices.length + b.estimates.length + b.subscriptions.length + b.purchases.length + b.payments.length === 0} icon={Receipt} emptyTitle={t('portal.m.noBilling')}>
        {(b) => (
          <>
            {b.subscriptions.length ? (
              <Card title={t('portal.m.subscriptions')}>
                <ul className="flex flex-col">
                  {b.subscriptions.map((s) => {
                    const running = s.status === 'active' || s.status === 'past-due' || s.status === 'paused';
                    const next = s.switching ? s.switching.planId : s.planId;
                    const offered = catalogue.data?.offers.find((o) => o.id === s.offerId)?.plans ?? [];
                    const own = s.switching?.mayKeep && s.planId && s.amount && !offered.some((p) => p.id === s.planId) ? [{ id: s.planId, name: s.name, amount: s.amount, recurring: s.recurring }] : [];
                    const plans = running && !s.cancelAtPeriodEnd ? [...own, ...offered].filter((p) => p.id !== next && (p.id !== s.planId || s.switching?.mayKeep !== false) && p.recurring !== null && p.amount.currency === s.amount?.currency) : [];
                    const quantity = s.nextQuantity ?? s.quantity;
                    const costs = (p: (typeof plans)[number]) => (p.id === s.planId && s.amount ? { ...s.amount, amountMicros: (s.amount.amountMicros / s.quantity) * quantity } : { ...p.amount, amountMicros: p.amount.amountMicros * quantity });
                    return (
                      <li key={s.id} className="flex flex-col gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-subscription">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="min-w-0 flex-1 text-body-medium text-text">{s.name}</span>
                          {s.cancelAtPeriodEnd ? <Badge tone="warning">{t('portal.m.ending')}</Badge> : s.status !== 'active' ? <Badge tone={TONE[subscriptionStatus(s)] ?? 'warning'}>{t(`money.status.${subscriptionStatus(s)}` as MessageKey)}</Badge> : null}
                          {s.amount ? <span className="font-mono text-mono-small text-text">{priceOf({ amount: s.amount, recurring: s.recurring })}</span> : null}
                        </div>
                        {s.status === 'paused' && !s.cancelAtPeriodEnd ? (
                          <span className="text-small text-text-muted" data-testid="member-subscription-paused">
                            {s.resumesOn ? `${t('portal.m.pausedUntil', { date: localDate(s.resumesOn) })} ` : ''}
                            {s.paidDaysLeft ? `${t('portal.m.pausedKeeps', { count: s.paidDaysLeft })} ` : s.paidDaysLeft === 0 && s.resumeCharge ? `${t('portal.m.pausedNoDays', { total: money(s.resumeCharge.total) })} ` : ''}
                          </span>
                        ) : null}
                        {s.nextPayment ? (
                          <span className="text-small text-text-muted">{t('portal.m.nextPayment', { date: format.date(new Date(s.nextPayment.at)), total: money(s.nextPayment.total) })}</span>
                        ) : s.currentPeriodEnd && (s.cancelAtPeriodEnd || s.status === 'active') ? (
                          <span className="text-small text-text-muted">{t(s.cancelAtPeriodEnd ? 'portal.m.endsOn' : 'portal.m.renewsOn', { date: format.date(new Date(s.currentPeriodEnd)) })}</span>
                        ) : null}
                        {s.nextPayment?.taxMayBeAdded || (!s.nextPayment && s.paidDaysLeft === 0 && s.resumeCharge?.taxMayBeAdded) ? <span className="text-small text-text-muted" data-testid="member-tax-may-be-added">{t('portal.m.taxMayBeAdded')}</span> : null}
                        {s.mayChangeCard ? (
                          <span className="flex items-center gap-2 text-small text-text-muted" data-testid="member-subscription-card">
                            {s.card ? t('portal.m.card', { brand: s.card.brand.charAt(0).toUpperCase() + s.card.brand.slice(1), last4: s.card.last4 }) : t('portal.m.noCard')}
                            <Button size="sm" variant="ghost" disabled={busy} onClick={() => void changeCard(s.id)} data-testid="member-subscription-change-card">
                              {t(s.card ? 'portal.m.changeCard' : 'portal.m.addCard')}
                            </Button>
                          </span>
                        ) : null}
                        {s.paymentsMade !== null && s.recurring?.payments ? <span className="text-small text-text-muted" data-testid="member-payments-made">{t('money.subscription.paymentsMade', { made: s.paymentsMade, count: s.recurring.payments })}</span> : null}
                        {s.switching ? (
                          <span className="text-small text-text-muted" data-testid="member-subscription-switching">
                            {s.switching.at ? t('portal.m.switching', { name: s.switching.name, date: format.date(new Date(s.switching.at)) }) : t('portal.m.switchingRenewal', { name: s.switching.name })}
                          </span>
                        ) : null}
                        <div className="flex flex-wrap gap-2">
                          {plans.map((p) => {
                            const first = s.plans?.find((x) => x.planId === p.id);
                            return (
                              <span key={p.id} className="flex flex-wrap items-center gap-2">
                                <Button size="sm" onClick={() => void act({ tool: 'memberships.portal.subscriptions.switch', input: { id: s.id, planId: p.id, confirmTotal: costs(p) }, done: () => t(p.id === s.planId ? 'portal.m.planKept' : 'portal.m.switched'), refresh, undoable: false, onError: reread })}>
                                  {t(p.id === s.planId ? 'portal.m.keepPlan' : 'portal.m.switchTo', { name: p.name, price: priceOf({ amount: costs(p), recurring: p.id === s.planId ? s.recurring : p.recurring }) })}
                                </Button>
                                {first?.coupon || first?.tax ? (
                                  <span className="text-small text-text-muted" data-testid="member-plan-charge">
                                    {first.tax && !first.coupon ? t('money.subscriptionPanel.withTax', { tax: money(first.tax) }) : t('portal.m.nextPayment', { date: format.date(new Date(first.at)), total: money(first.total) })}
                                  </span>
                                ) : s.taxMayBeAdded?.includes(p.id) && costs(p).amountMicros > 0 ? (
                                  <span className="text-small text-text-muted" data-testid="member-plan-charge">
                                    {t('portal.m.taxMayBeAdded')}
                                  </span>
                                ) : null}
                              </span>
                            );
                          })}
                          {s.mayResume ? (
                            <Button
                              size="sm"
                              variant="primary"
                              disabled={busy}
                              onClick={() => (s.resumeCharge && !s.paidDaysLeft && (s.resumeCharge.at > (s.currentPeriodEnd ?? '') || Date.parse(s.resumeCharge.at) <= Date.now()) ? setResuming(s.id) : void resume(s.id))}
                              data-testid="member-subscription-resume"
                            >
                              {t('money.subscription.resume')}
                            </Button>
                          ) : null}
                          {s.mayCancel && !s.cancelAtPeriodEnd ? (
                            <Button size="sm" variant="danger" onClick={() => setCancelling({ id: s.id, name: s.name, until: s.status === 'active' ? s.currentPeriodEnd : null })} data-testid="member-subscription-cancel">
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
            {b.invoices.length ? <MemberInvoices title={t('portal.m.invoices')} invoices={b.invoices} /> : null}
            {b.estimates.length ? (
              <Card title={t('portal.m.estimates')}>
                <ul className="flex flex-col">
                  {b.estimates.map((e) => (
                    <li key={e.id} className="flex flex-wrap items-center gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-estimate">
                      <span className="min-w-0 flex-1 text-body-medium text-text">{e.number}</span>
                      <span className="font-mono text-mono-small text-text">{e.startsFrom ? t('money.estimate.from', { amount: money(e.startsFrom) }) : money(e.total)}</span>
                      {e.status === 'sent' ? null : <Badge tone={e.status === 'accepted' ? 'success' : 'neutral'}>{t(`money.status.${e.status}` as MessageKey)}</Badge>}
                      {e.url ? (
                        <Button size="sm" variant={e.status === 'sent' ? 'primary' : 'secondary'} asChild>
                          <a href={e.url} data-testid="member-estimate-view">
                            {t('portal.m.view')}
                          </a>
                        </Button>
                      ) : null}
                    </li>
                  ))}
                </ul>
              </Card>
            ) : null}
            {b.payments.length + free(b).length ? (
              <Card title={t('portal.m.payments')}>
                <ul className="flex flex-col">
                  {b.payments.map((p) => (
                    <li key={p.id} className="flex flex-wrap items-center gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-payment">
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="text-body-medium text-text">{p.items.join(', ') || t('portal.m.payment')}</span>
                        <span className="text-small text-text-muted">{format.date(new Date(p.paidAt))}</span>
                      </span>
                      <span className="font-mono text-mono-small text-text">{money(p.amount)}</span>
                      {p.refunded && p.refunded.amountMicros > 0 ? <Badge tone="neutral">{t('portal.m.refunded', { amount: money(p.refunded) })}</Badge> : null}
                      <Button size="sm" disabled={busy} onClick={() => void receipt(p.id)} data-testid="member-payment-receipt">
                        {t('portal.m.receipt')}
                      </Button>
                    </li>
                  ))}
                  {free(b).map((p) => (
                    <li key={p.id} className="flex flex-wrap items-center gap-2 border-b border-border p-4 last:border-b-0" data-testid="member-purchase">
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="text-body-medium text-text">{p.items.join(', ')}</span>
                        <span className="text-small text-text-muted">{format.date(new Date(p.boughtAt))}</span>
                      </span>
                      <span className="font-mono text-mono-small text-text">{money(p.total)}</span>
                    </li>
                  ))}
                </ul>
              </Card>
            ) : null}
          </>
        )}
      </MemberRead>
      <ConfirmDialog
        open={cancelling !== null}
        title={t('portal.m.cancelTitle', { name: cancelling?.name ?? '' })}
        description={cancelling?.until ? t('portal.m.cancelHint', { date: format.date(new Date(cancelling.until)) }) : t('portal.m.cancelHintLate')}
        confirm={t('portal.m.cancel')}
        keep={t('portal.m.keep')}
        onConfirm={() => void cancel()}
        onClose={() => setCancelling(null)}
        busy={busy}
        testId="member-subscription-cancel-dialog"
      />
      <ConfirmDialog
        open={resuming !== null}
        tone="primary"
        title={t('portal.m.resumeTitle', { name: paused?.name ?? '' })}
        description={t('portal.m.resumeHint', { total: charge ? money(charge) : '' })}
        confirm={t('portal.m.resumeAndPay', { total: charge ? money(charge) : '' })}
        keep={t('records.cancel')}
        onConfirm={() => resuming && void resume(resuming, charge)}
        onClose={() => setResuming(null)}
        busy={busy}
        testId="member-subscription-resume-dialog"
      />
    </div>
  );
}

function MemberFileList({ title, files, onOpen, testId }: { title: string; files: { id: string; name: string; note: string | null }[]; onOpen: (id: string) => void; testId: string }) {
  if (files.length === 0) return null;
  return (
    <section className="flex flex-col gap-2">
      <h2 className="text-body-medium text-text">{title}</h2>
      <ul className="flex flex-col gap-2">
        {files.map((f) => (
          <li key={f.id}>
            <button type="button" className="flex w-full items-center gap-3 rounded-md border border-border bg-surface p-4 text-start hover:bg-hover" onClick={() => onOpen(f.id)} data-testid={testId}>
              <Icon icon={Download} size="sm" className="text-text-muted" />
              <span className="min-w-0 flex-1 truncate text-body text-text">{f.name}</span>
              {f.note ? <span className="text-small text-text-muted">{f.note}</span> : null}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function MemberFilesScreen() {
  const { t, format } = useApp();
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
        api.cache.invalidate('memberships.portal.files.list');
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
      <MemberRead query={list} empty={(d) => d.files.length + d.sent.length === 0} icon={FileText} emptyTitle={t('portal.m.noFiles')}>
        {(d) => (
          <>
            <MemberFileList title={t('portal.m.filesShared')} files={d.files.map((f) => ({ id: f.id, name: f.name, note: f.folder }))} onOpen={(id) => void open(id)} testId="member-file" />
            <MemberFileList title={t('portal.m.filesSent')} files={d.sent.map((f) => ({ id: f.id, name: f.name, note: format.date(new Date(f.sentAt)) }))} onOpen={(id) => void open(id)} testId="member-sent-file" />
          </>
        )}
      </MemberRead>
    </div>
  );
}

export function MemberProfileScreen() {
  const { t, prefs } = useApp();
  const act = useAct();
  const profile = useToolQuery('memberships.portal.profile.get', {});
  const [zone, setZone] = useState<string | null>(null);
  const p = profile.data;
  const shownZone = zone ?? p?.timeZone ?? prefs.timeZone;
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
  const visits = useToolQuery('memberships.visits.list', open ? {} : null).data?.balances[0]?.packs ?? [];
  const visitWords = useVisitWords();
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
            {visits.map((v) => (
              <Notice key={v.id} tone="warning" title={v.name} description={visitWords.left(v)} data-testid="member-delete-visits" />
            ))}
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
