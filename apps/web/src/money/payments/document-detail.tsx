// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, cn, Dialog, DialogContent, FieldRow, Icon, Mono, Notice, Sheet, SheetContent, Skeleton, Switch, Textarea } from '@mados/ui';
import { Bell, Check, Clock, Download, Eye, FileStack, Link2, Pencil, Send, X, XCircle } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { PersonName, usePeople } from '../../shared/people.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useToast } from '../../shell/toasts.tsx';
import { ContactName, errorOf, useAct } from '../common.tsx';
import { PdfView } from '../pdf-view.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { DOCUMENT_READS, useEditDraft, useSendDocument } from './documents.tsx';
import { IfMay } from '../../shared/may.tsx';
import { RoleChip } from './prose-view.tsx';
import { TONE } from './types.ts';
import { downloadPdf } from './prose.ts';
import { CountersignDialog } from './countersign.tsx';
import { useCopyDocument } from './document-copy.ts';

const OPEN = new Set(['draft', 'sent']);
const PROBLEMS = new Set(['failed', 'complained', 'blocked']);

export function EmptyBlanks({ names, className }: { names: readonly string[]; className?: string }) {
  const { t, format } = useApp();
  return <Notice tone="warning" {...(className ? { className } : {})} title={t('money.document.emptyBlanks')} description={format.list(names)} data-testid="document-empty-blanks" />;
}

export function DocumentDetail({ id, onClose }: { id: string | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const copyDocument = useCopyDocument();
  const { send, picker } = useSendDocument();
  const editDraft = useEditDraft();
  const toast = useToast();
  const doc = useToolQuery('payments.documents.get', id ? { id } : null);
  const [withdrawing, setWithdrawing] = useState(false);
  const [countersigning, setCountersigning] = useState(false);
  const [reading, setReading] = useState(false);
  const d = doc.data;
  const copy = (url: string) =>
    void navigator.clipboard.writeText(url).then(
      () => toast({ message: t('money.docDetail.linkCopied') }),
      () => toast({ message: url }),
    );
  const download = async () => {
    if (!d) return;
    try {
      const out = await api.call('payments.documents.pdf', { id: d.id });
      downloadPdf(out.pdfBase64, d.title);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const open = d !== undefined && OPEN.has(d.status);
  const edit = d ? editDraft(d) : null;
  const someoneToSend = d !== undefined && (d.status === 'draft' || d.recipients.some((r) => r.role !== 'viewer' && r.status !== 'signed' && r.status !== 'declined'));
  const templates = useToolQuery('payments.documents.templates.list', d ? {} : null);
  const roleOrder = templates.data?.templates.find((tp) => tp.id === d?.templateId)?.roles ?? (d ? [...d.recipients].sort((a, b) => (a.order ?? 0) - (b.order ?? 0)).flatMap((x) => (x.as ? [x.as] : [])).concat(d.business ? [d.business.role] : []) : []);
  return (
    <Sheet open={id !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={d?.title ?? t('money.documentSign.heading')} closeLabel={t('shell.close')} data-testid="document-detail">
        {doc.error ? <Notice tone="danger" title={t('money.readError')} description={doc.error.message} /> : null}
        {!d ? (
          <Skeleton className="h-64 w-full" />
        ) : (
          <div className="flex flex-col gap-5">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={TONE[d.status] ?? 'neutral'}>{t(`money.document.status.${d.status}` as MessageKey)}</Badge>
              {d.expiresOn ? <span className="text-small text-text-secondary">{t('money.document.expires', { date: format.calendarDate(new Date(`${d.expiresOn}T12:00:00Z`)) })}</span> : null}
              {d.remindEveryDays ? <span className="text-small text-text-secondary">{t('money.docDetail.remindsEvery', { n: d.remindEveryDays })}</span> : null}
            </div>
            {d.blanks.length > 0 ? <EmptyBlanks names={d.blanks} /> : null}
            {d.withdrawReason ? <Notice tone="warning" title={t('money.docDetail.withdrawnBecause')} description={d.withdrawReason} /> : null}
            <WaitingOn
              doc={d}
              onRemind={() => void act({ tool: 'payments.documents.remind', input: { id: d.id }, done: (out) => t('money.docDetail.reminded', { n: out.reminded }), refresh: DOCUMENT_READS, undoable: false })}
              onCopy={copy}
              onWithdraw={() => setWithdrawing(true)}
            />
            {d.business && d.business.signedAt === null && (open || d.status === 'awaiting-payment') ? (
              <Notice
                tone="info"
                title={t('money.docDetail.waitsForYou', { role: d.business.role })}
                action={
                  <Button size="sm" variant="primary" onClick={() => setCountersigning(true)} data-testid="detail-countersign">
                    {t('money.docDetail.signAs', { role: d.business.role })}
                  </Button>
                }
              />
            ) : null}
            {d.business?.signedAt ? <p className="text-small text-text-secondary">{t('money.docDetail.signedAs', { role: d.business.role })}</p> : null}
            <div className="flex flex-wrap gap-2">
              {open && someoneToSend ? (
                <Button
                  size="sm"
                  variant="primary"
                  onClick={() => send(d)}
                  data-testid="detail-send"
                >
                  <Icon icon={Send} size="sm" />
                  {d.status === 'draft' ? t('money.invoice.send') : t('money.invoice.sendAgain')}
                </Button>
              ) : null}
              {edit ? (
                <IfMay tool="payments.documents.update">
                  <Button size="sm" onClick={edit} data-testid="detail-edit">
                    <Icon icon={Pencil} size="sm" />
                    {t('money.docDetail.edit')}
                  </Button>
                </IfMay>
              ) : null}
              <Button size="sm" onClick={() => setReading(true)} data-testid="detail-view">
                <Icon icon={Eye} size="sm" />
                {t('money.document.view')}
              </Button>
              <Button size="sm" onClick={() => void download()} data-testid="detail-download">
                <Icon icon={Download} size="sm" />
                {t('money.docDetail.download')}
              </Button>
              <Button
                size="sm"
                onClick={() => void copyDocument(d.id)}
                data-testid="detail-clone"
              >
                <Icon icon={FileStack} size="sm" />
                {t('money.docDetail.clone')}
              </Button>
              {(open || d.status === 'awaiting-payment') && waitingOf(d) === null ? (
                <Button size="sm" variant="ghost" onClick={() => setWithdrawing(true)} data-testid="detail-withdraw">
                  <Icon icon={XCircle} size="sm" />
                  {t('money.document.withdraw')}
                </Button>
              ) : null}
            </div>
            <section className="flex flex-col gap-2" aria-labelledby="detail-recipients">
              <h3 id="detail-recipients" className="text-small-medium text-text-secondary">
                {t('money.document.recipients')}
              </h3>
              <ul className="flex flex-col divide-y divide-border">
                {d.recipients.map((r) => {
                  const undelivered = r.status !== 'signed' && r.status !== 'declined' && r.delivery && PROBLEMS.has(r.delivery.status) ? r.delivery : null;
                  return (
                    <li key={r.contactId} className="flex flex-col gap-2 py-3" data-testid="detail-recipient" data-status={r.status}>
                      <div className="flex items-center gap-2">
                        <span className="flex min-w-0 flex-1 flex-col gap-1">
                          <span className="truncate text-body-medium">
                            <ContactName id={r.contactId} />
                          </span>
                          <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-small text-text-secondary">
                            {r.as ? <RoleChip roles={roleOrder} role={r.as} /> : null}
                            {[t(`money.document.role.${r.role}` as MessageKey), r.order === null ? null : t('money.docDetail.order', { n: r.order + 1 })].filter(Boolean).join(' · ')}
                          </span>
                        </span>
                        {undelivered ? (
                          <Badge tone="danger" data-testid="detail-delivery">
                            {t(`money.docDetail.delivery.${undelivered.channel}.${undelivered.status}` as MessageKey)}
                          </Badge>
                        ) : null}
                        {r.url && open ? (
                          <Button size="icon-sm" variant="ghost" aria-label={t('money.docDetail.copyLinkFor', { role: r.as ?? t(`money.document.role.${r.role}` as MessageKey) })} title={t('money.docDetail.copyLink')} onClick={() => copy(r.url ?? '')} data-testid="detail-copy-link">
                            <Icon icon={Link2} size="sm" />
                          </Button>
                        ) : null}
                      </div>
                      <Timeline doc={d} recipient={r} />
                      {undelivered ? (
                        <span className="text-small text-danger" data-testid="detail-delivery-reason">
                          {[undelivered.reason, open ? t('money.docDetail.deliveryFix') : null].filter(Boolean).join(' ')}
                        </span>
                      ) : null}
                      {r.declineReason ? <p className="text-small text-text-secondary">{t('money.docDetail.declinedSaying', { reason: r.declineReason })}</p> : null}
                    </li>
                  );
                })}
              </ul>
            </section>
            <section className="flex flex-col gap-2" aria-labelledby="detail-history">
              <h3 id="detail-history" className="text-small-medium text-text-secondary">
                {t('money.docDetail.history')}
              </h3>
              <ol className="flex flex-col gap-2" data-testid="detail-history">
                {[...d.history].reverse().map((h, i) => (
                  <li key={i} className="flex flex-col">
                    <span className="flex flex-wrap items-baseline gap-x-1.5 text-body">
                      <span className="font-medium">{t(`money.docDetail.action.${h.action}` as MessageKey)}</span>
                      {h.contactId ? <ContactName id={h.contactId} /> : h.action === 'countersigned' && d.business?.signedBy ? <SignedFor userId={d.business.signedBy} signedName={d.business.signedName} /> : null}
                      <TypedName doc={d} entry={h} />
                    </span>
                    <span className="text-small text-text-muted">
                      <Mono>{format.dateTime(new Date(h.at))}</Mono>
                      {h.address ? ` · ${h.address}` : ''}
                    </span>
                  </li>
                ))}
              </ol>
            </section>
          </div>
        )}
        {d ? <WithdrawDialog open={withdrawing} id={d.id} title={d.title} onClose={() => setWithdrawing(false)} /> : null}
        <DocumentPdf doc={d && reading ? d : null} onClose={() => setReading(false)} />
        {d && countersigning ? <CountersignDialog doc={d} open onClose={() => setCountersigning(false)} /> : null}
        {picker}
      </SheetContent>
    </Sheet>
  );
}

function TypedName({ doc, entry }: { doc: Doc; entry: Doc['history'][number] }) {
  const { t } = useApp();
  const name = entry.action === 'signed' || entry.action === 'approved' ? doc.recipients.find((r) => r.contactId === entry.contactId)?.signedAs : null;
  return name ? <span className="text-text-muted">{t('money.docDetail.signedUnder', { name })}</span> : null;
}

function SignedFor({ userId, signedName }: { userId: string; signedName: string | null }) {
  const { t } = useApp();
  const { byId } = usePeople();
  const now = byId(userId)?.name;
  return (
    <>
      <PersonName userId={userId} />
      {signedName !== null && now !== undefined && signedName !== now ? <span className="text-text-muted">{t('money.docDetail.signedUnder', { name: signedName })}</span> : null}
    </>
  );
}

export function DocumentPdf({ doc, onClose }: { doc: Pick<Doc, 'id' | 'title'> | null; onClose: () => void }) {
  const { t } = useApp();
  const pdf = useToolQuery('payments.documents.pdf', doc ? { id: doc.id } : null);
  return (
    <Dialog open={doc !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={doc?.title ?? ''} closeLabel={t('shell.close')} className="sm:max-w-3xl" data-testid="document-pdf">
        {pdf.data?.signed ? <Badge tone="success">{t('money.document.signedCopy')}</Badge> : null}
        {pdf.error ? <ReadNotice title={t('money.readError')} error={pdf.error} /> : null}
        {pdf.data ? <PdfView base64={pdf.data.pdfBase64} label={doc?.title ?? ''} /> : pdf.error ? null : <Skeleton className="h-96 w-full" />}
      </DialogContent>
    </Dialog>
  );
}

export function WithdrawDialog({ open, id, title, onClose }: { open: boolean; id: string; title: string; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [reason, setReason] = useState('');
  const [notify, setNotify] = useState(true);
  const [busy, setBusy] = useState(false);
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.docDetail.withdrawTitle', { title })} closeLabel={t('shell.close')} className="sm:max-w-lg" data-testid="withdraw-dialog">
        <div className="flex flex-col gap-3">
          <p className="text-body text-text-secondary">{t('money.docDetail.withdrawHint')}</p>
          <FieldRow label={t('money.docDetail.reason')} htmlFor="withdraw-reason">
            <Textarea id="withdraw-reason" value={reason} maxLength={2000} onChange={(e) => setReason(e.target.value)} data-testid="withdraw-reason" />
          </FieldRow>
          <label className="flex items-center justify-between gap-2 text-body">
            {t('money.docDetail.notify')}
            <Switch checked={notify} onCheckedChange={setNotify} />
          </label>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose} disabled={busy}>
              {t('records.cancel')}
            </Button>
            <Button
              variant="danger"
              disabled={busy}
              onClick={() =>
                void (async () => {
                  setBusy(true);
                  const out = await act({ tool: 'payments.documents.withdraw', input: { id, notify, ...(reason.trim() ? { reason: reason.trim() } : {}) }, done: () => t('money.document.withdrawn', { title }), refresh: DOCUMENT_READS, undoable: false });
                  setBusy(false);
                  if (out) onClose();
                })()
              }
              data-testid="withdraw-confirm"
            >
              {t('money.document.withdraw')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

type Doc = ToolOutput<'payments.documents.get'>;
type Recipient = Doc['recipients'][number];

function waitingOf(doc: Doc): { due: Recipient[]; business: string | null; payment: boolean } | null {
  if (doc.status === 'awaiting-payment') return { due: [], business: null, payment: true };
  if (doc.status !== 'sent') return null;
  const due = doc.recipients.filter((r) => r.role !== 'viewer' && (r.status === 'sent' || r.status === 'viewed'));
  const business = due.length === 0 && doc.business && doc.business.signedAt === null ? doc.business.role : null;
  return due.length > 0 || business ? { due, business, payment: false } : null;
}

function WaitingOn({ doc, onRemind, onCopy, onWithdraw }: { doc: Doc; onRemind: () => void; onCopy: (url: string) => void; onWithdraw: () => void }) {
  const { t, format } = useApp();
  const waiting = waitingOf(doc);
  if (!waiting) return null;
  const { due } = waiting;
  const names = due.map((r) => r.as ?? t(`money.document.role.${r.role}` as MessageKey));
  const words = waiting.payment ? t('money.docDetail.waitingPayment') : t('money.docDetail.waitingFor', { names: names.length > 0 ? format.list(names) : (waiting.business ?? '') });
  const only = due.length === 1 ? due[0] : undefined;
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid="detail-waiting" role="status">
      <span className="flex items-center gap-2 text-body-medium">
        <Icon icon={Clock} size="sm" className="text-text-muted" />
        {words}
      </span>
      <span className="flex flex-wrap gap-2">
        {due.length > 0 ? (
          <Button size="sm" onClick={onRemind} data-testid="detail-remind">
            <Icon icon={Bell} size="sm" />
            {t('money.docDetail.remind')}
          </Button>
        ) : null}
        {only?.url ? (
          <Button size="sm" variant="ghost" onClick={() => onCopy(only.url ?? '')} data-testid="detail-waiting-copy">
            <Icon icon={Link2} size="sm" />
            {t('money.docDetail.copyLink')}
          </Button>
        ) : null}
        <Button size="sm" variant="ghost" onClick={onWithdraw} data-testid="detail-withdraw">
          <Icon icon={XCircle} size="sm" />
          {t('money.document.withdraw')}
        </Button>
      </span>
    </div>
  );
}

function Timeline({ doc, recipient: r }: { doc: Doc; recipient: Recipient }) {
  const { t, format } = useApp();
  const mine = doc.history.filter((h) => h.contactId === r.contactId);
  const first = (actions: readonly string[]) => mine.find((h) => actions.includes(h.action))?.at ?? null;
  const shared = doc.history.find((h) => h.action === 'link')?.at ?? null;
  const sentAt = first(['sent']) ?? (r.status !== 'waiting' ? shared : null);
  const reminders = mine.filter((h) => h.action === 'reminded').length;
  const viewedAt = first(['viewed']);
  const doneAt = first(['signed', 'approved', 'declined']);
  const declined = r.status === 'declined';
  const steps: { key: string; label: string; at: string | null; done: boolean; danger: boolean }[] = [
    { key: 'sent', label: r.status === 'waiting' ? t('money.docDetail.step.waiting') : t('money.docDetail.step.sent'), at: sentAt, done: r.status !== 'waiting', danger: false },
    { key: 'viewed', label: t('money.docDetail.step.viewed'), at: viewedAt, done: viewedAt !== null || r.status === 'viewed' || r.status === 'signed' || declined, danger: false },
  ];
  if (r.role !== 'viewer') {
    steps.push({
      key: 'done',
      label: declined ? t('money.docDetail.step.declined') : r.role === 'approver' ? t('money.docDetail.step.approved') : t('money.docDetail.step.signed'),
      at: doneAt,
      done: r.status === 'signed' || declined,
      danger: declined,
    });
  }
  return (
    <ol className={cn('grid gap-2', steps.length === 3 ? 'grid-cols-3' : 'grid-cols-2')} aria-label={t('money.docDetail.timeline')} data-testid="detail-timeline">
      {steps.map((s, i) => (
        <li key={s.key} className="flex min-w-0 flex-col gap-1" data-step={s.key} data-done={s.done}>
          <span className="flex items-center gap-1">
            <span
              className={cn(
                'inline-flex size-4 shrink-0 items-center justify-center rounded-full border',
                s.danger ? 'border-danger bg-danger text-primary-text' : s.done ? 'border-success bg-success text-primary-text' : 'border-border-strong bg-surface',
              )}
              aria-hidden
            >
              {s.done ? <Icon icon={s.danger ? X : Check} size="sm" strong /> : null}
            </span>
            {i < steps.length - 1 ? <span className={cn('h-px flex-1', s.done ? 'bg-success' : 'bg-border')} aria-hidden /> : null}
          </span>
          <span className={cn('text-small', s.done ? 'text-text' : 'text-text-muted')}>
            {s.label}
            <span className="sr-only">{s.done ? t('money.docDetail.step.doneSr') : t('money.docDetail.step.notYetSr')}</span>
          </span>
          {s.at ? <span className="text-caption text-text-muted">{format.dateTime(new Date(s.at))}</span> : null}
          {s.key === 'sent' && reminders > 0 ? <span className="text-caption text-text-muted">{t('money.docDetail.remindedTimes', { count: reminders })}</span> : null}
        </li>
      ))}
    </ol>
  );
}
