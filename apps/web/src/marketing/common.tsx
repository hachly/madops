// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, Icon, Input, Label, Mono, Notice, Textarea } from '@mados/ui';
import { Check, Copy, Send, UserCheck, X } from 'lucide-react';
import type { ReactNode } from 'react';
import { useMemo, useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import { useBusinessZone } from '../shared/business-zone.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { createFormatters, type Formatters } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { useAct } from '../money/common.tsx';
import { IfMay } from '../shared/may.tsx';
import { usePeople } from '../shared/people.tsx';
import { CAMPAIGN_READS, STATUS_TONE, type ApprovalRequest, type ApprovalState, type SentTo } from './types.ts';

export { useBusinessZone };

export function useZone(): string {
  return useBusinessZone().zone;
}

export function useZonedFormat(zone: string): Formatters {
  const { prefs } = useApp();
  return useMemo(() => createFormatters({ locale: prefs.locale, dateLocale: prefs.dateLocale, timeZone: zone, hourCycle: prefs.hourCycle }), [prefs.locale, prefs.dateLocale, prefs.hourCycle, zone]);
}

export { addDays, dayDate, instantOf, localDay, localTime } from './date-range.ts';

export function StatusBadge({ status }: { status: string }) {
  const { t } = useApp();
  return (
    <Badge tone={STATUS_TONE[status] ?? 'neutral'} data-status={status}>
      {t(`marketing.status.${status}` as MessageKey)}
    </Badge>
  );
}

export function useEmailStatus(): (item: { status: string; sentTo?: SentTo }) => string {
  const { t, format } = useApp();
  return ({ status, sentTo }) => {
    if (status === 'failed' && !sentTo?.count) return t('marketing.email.notSent');
    if (status === 'sent' && sentTo && sentTo.count < sentTo.of) return t('marketing.email.sentTo', { count: format.number(sentTo.count), total: format.number(sentTo.of) });
    return t(`marketing.status.${status}` as MessageKey);
  };
}

export function EmailStatusBadge({ item }: { item: { status: string; sentTo?: SentTo } }) {
  const said = useEmailStatus();
  return (
    <Badge tone={STATUS_TONE[item.status] ?? 'neutral'} data-status={item.status}>
      {said(item)}
    </Badge>
  );
}

const APPROVAL_LABEL = { requested: 'marketing.approval.requested', approved: 'marketing.approval.approved', rejected: 'marketing.approval.rejected' } as const;

export function ApprovalBadge({ approval }: { approval: ApprovalState }) {
  const { t } = useApp();
  if (approval === 'none') return null;
  return <Badge tone={STATUS_TONE[approval] ?? 'neutral'}>{t(APPROVAL_LABEL[approval])}</Badge>;
}

export function ApprovalRequired({ error }: { error: ToolCallError | null }) {
  const { t } = useApp();
  if (!error || error.code !== 'approval_required') return null;
  return <Notice tone="warning" title={t('marketing.approvalRequired')} description={error.message} data-testid="approval-required" />;
}

function useNames(): (ids: readonly string[]) => string {
  const { t } = useApp();
  const { session } = useApi();
  const { byId } = usePeople();
  return (ids) => ids.map((id) => (id === session.userId ? t('shared.person.you') : (byId(id)?.name ?? t('shared.person.someone')))).join(', ');
}

function useAsker(): (requestedBy: string) => string {
  const { t } = useApp();
  const names = useNames();
  return (requestedBy) => (requestedBy.startsWith('user:') ? names([requestedBy.slice(5)]) : t('marketing.approval.anAgent'));
}

export interface ApprovalCardProps {
  campaignId: string;
  request: ApprovalRequest | null | undefined;
  contentVersion: number;
  open: boolean;
  beforeAsk?: () => Promise<boolean>;
  children?: ReactNode;
}

export function ApprovalCard({ campaignId, request, contentVersion, open, beforeAsk, children }: ApprovalCardProps) {
  const { t, format } = useApp();
  const { session } = useApi();
  const act = useAct();
  const names = useNames();
  const asker = useAsker();
  const [asking, setAsking] = useState(false);
  const [deciding, setDeciding] = useState<'approve' | 'reject' | null>(null);
  const [comment, setComment] = useState('');
  const refresh = [...CAMPAIGN_READS];
  const waiting = request?.status === 'waiting';
  const clientEmail = waiting ? request.clientReviewEmail : null;
  const asked = request?.requestedBy === `user:${session.userId}`;
  const mine = waiting && (request.approverIds.includes(session.userId) || (clientEmail && asked));
  const [shared, setShared] = useState<{ campaignId: string; version: number; url: string } | null>(null);
  const decisionLabel = (decision: 'approve' | 'reject') => {
    if (clientEmail) return t(decision === 'approve' ? 'marketing.approval.recordStaffReview' : 'marketing.approval.staffSuggestChanges');
    return t(decision === 'approve' ? 'marketing.approval.approve' : 'marketing.approval.reject');
  };
  const getClientLink = async () => {
    if (!clientEmail || (beforeAsk && !(await beforeAsk()))) return;
    const made = await act({
      tool: 'campaigns.review-links.create',
      input: { id: campaignId, email: clientEmail },
      done: () => t('marketing.approval.linkMade'),
      refresh,
    });
    if (made?.url) setShared({ campaignId, version: contentVersion, url: made.url });
  };

  const decide = async (decision: 'approve' | 'reject') => {
    const done = await act({
      tool: 'campaigns.approval.decide',
      input: { id: campaignId, decision, contentVersion, ...(comment.trim() ? { comment: comment.trim() } : {}) },
      done: (result) => t(result.status === 'waiting' ? 'marketing.approval.staffReviewSaved' : decision === 'approve' ? 'marketing.approval.approvedDone' : 'marketing.approval.rejected'),
      refresh,
      undoable: false,
    });
    if (done) {
      setDeciding(null);
      setComment('');
    }
  };

  return (
    <Card title={t('marketing.approval.title')} data-testid="approval-card">
      <div className="flex flex-col gap-3 p-3">
        {waiting ? (
          <Notice
            tone="warning"
            title={t('marketing.approval.waitingFor', { names: names(request.approverIds) || t('marketing.approval.reviewersOnly') })}
            description={[t('marketing.approval.askedBy', { name: asker(request.requestedBy), when: format.dateTime(new Date(request.requestedAt)) }), request.message ? `“${request.message}”` : ''].filter(Boolean).join(': ')}
            data-testid="approval-waiting"
          />
        ) : null}
        {clientEmail ? (
          <div className="flex flex-col items-start gap-2">
            <p className="text-body">{t('marketing.approval.shareRevised', { email: clientEmail })}</p>
            <IfMay tool="campaigns.review-links.create">
              <Button onClick={() => void getClientLink()}>{t('marketing.approval.getReviewLink')}</Button>
            </IfMay>
            {shared?.campaignId === campaignId && shared.version === contentVersion ? <CopyLine value={shared.url} testId="review-link-url" /> : null}
            {request?.staffReview && request.staffReview.contentVersion === contentVersion ? (
              <div className="text-small text-text-muted">
                <p>{t(request.staffReview.recommendation === 'reject' ? 'marketing.approval.staffSuggestedChanges' : 'marketing.approval.staffReviewed', { name: request.staffReview.name })}</p>
                {request.staffReview.comment ? <p>{request.staffReview.comment}</p> : null}
              </div>
            ) : null}
          </div>
        ) : null}
        {waiting && request.reviewLinks.length ? (
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="review-links">
            {request.reviewLinks.map((l) => (
              <li key={l.id} className="flex min-h-row flex-wrap items-center gap-2 px-2 py-1" data-testid={`review-link-${l.id}`}>
                <span className="min-w-0 flex-1 truncate text-body">{l.email}</span>
                {l.status === 'revoked' ? (
                  <Badge>{t('marketing.status.revoked')}</Badge>
                ) : l.expired ? (
                  <Badge tone="warning">{t('marketing.status.expired')}</Badge>
                ) : (
                  <>
                    <span className="text-small text-text-muted">{t('marketing.approval.linkUntil', { when: format.date(new Date(l.expiresAt)) })}</span>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => void act({ tool: 'campaigns.review-links.revoke', input: { id: l.id }, done: () => t('marketing.approval.linkRevoked', { email: l.email }), refresh })}
                      data-testid={`review-link-revoke-${l.id}`}
                    >
                      {t('marketing.approval.revokeLink')}
                    </Button>
                  </>
                )}
              </li>
            ))}
          </ul>
        ) : null}
        {request && request.status === 'approved' ? (
          <Notice tone="success" title={t('marketing.approval.approvedBy', { name: request.decider ?? '', when: request.decidedAt ? format.dateTime(new Date(request.decidedAt)) : '' })} description={request.comment ?? undefined} />
        ) : null}
        {request && request.status === 'rejected' ? (
          <Notice tone="danger" title={t('marketing.approval.rejectedBy', { name: request.decider ?? '' })} description={request.comment ?? undefined} data-testid="approval-rejected" />
        ) : null}
        {children}
        {mine ? (
          <div className="flex flex-wrap gap-2">
            {asked && !clientEmail ? null : (
              <Button variant="primary" onClick={() => setDeciding('approve')} data-testid="approval-approve">
                <Icon icon={Check} size="sm" />
                {decisionLabel('approve')}
              </Button>
            )}
            <Button variant="danger" onClick={() => setDeciding('reject')} data-testid="approval-reject">
              <Icon icon={X} size="sm" />
              {decisionLabel('reject')}
            </Button>
          </div>
        ) : null}
        {open ? (
          <div className="flex flex-wrap gap-2">
            <Button onClick={() => setAsking(true)} data-testid="approval-ask">
              <Icon icon={UserCheck} size="sm" />
              {waiting ? t('marketing.approval.addApprovers') : t('marketing.approval.ask')}
            </Button>
          </div>
        ) : null}
      </div>
      <AskDialog open={asking} onClose={() => setAsking(false)} campaignId={campaignId} {...(beforeAsk ? { beforeAsk } : {})} />
      <Dialog open={deciding !== null} onOpenChange={(o) => (o ? null : setDeciding(null))}>
        <DialogContent title={decisionLabel(deciding ?? 'approve')} closeLabel={t('shell.close')}>
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (deciding) void decide(deciding);
            }}
          >
            <Label htmlFor="approval-comment">{t('marketing.approval.comment')}</Label>
            <Textarea id="approval-comment" value={comment} onChange={(e) => setComment(e.target.value)} rows={3} />
            <div className="flex justify-end gap-2">
              <Button variant="ghost" type="button" onClick={() => setDeciding(null)}>
                {t('records.cancel')}
              </Button>
              <Button variant={deciding === 'reject' ? 'danger' : 'primary'} type="submit" data-testid="approval-decide">
                {decisionLabel(deciding ?? 'approve')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </Card>
  );
}

function AskDialog({ open, onClose, campaignId, beforeAsk }: { open: boolean; onClose: () => void; campaignId: string; beforeAsk?: () => Promise<boolean> }) {
  const { t } = useApp();
  const { session } = useApi();
  const act = useAct();
  const { people, loading } = usePeople();
  const [chosen, setChosen] = useState<string[]>([]);
  const [message, setMessage] = useState('');
  const [email, setEmail] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const refresh = [...CAMPAIGN_READS];
  const others = people.filter((p) => p.status === 'active' && p.id !== session.userId);

  const ask = async () => {
    if (beforeAsk && !(await beforeAsk())) return;
    const done = await act({
      tool: 'campaigns.approval.request',
      input: { id: campaignId, approverIds: chosen, ...(message.trim() ? { message: message.trim() } : {}) },
      done: () => t('marketing.approval.sent'),
      refresh,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (done) {
      setChosen([]);
      setMessage('');
      onClose();
    }
  };
  const makeLink = async () => {
    if (beforeAsk && !(await beforeAsk())) return;
    const made = await act({
      tool: 'campaigns.review-links.create',
      input: { id: campaignId, email: email.trim() },
      done: () => t('marketing.approval.linkMade'),
      refresh,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (made) setLink(made.url);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) {
          setLink(null);
          setError(null);
          onClose();
        }
      }}
    >
      <DialogContent title={t('marketing.approval.ask')} closeLabel={t('shell.close')} data-testid="approval-dialog">
        <div className="flex flex-col gap-4">
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1 text-small-medium text-text-muted">{t('marketing.approval.approvers')}</legend>
            <div className="flex max-h-56 flex-col gap-1 overflow-y-auto">
              {others.map((p) => (
                <label key={p.id} className="flex min-h-control items-center gap-2 text-body">
                  <Checkbox checked={chosen.includes(p.id)} onCheckedChange={(c) => setChosen((now) => (c === true ? [...now, p.id] : now.filter((id) => id !== p.id)))} data-testid={`approver-${p.name}`} />
                  <span className="min-w-0 truncate">{p.name}</span>
                  <span className="min-w-0 truncate text-small text-text-muted">{p.email}</span>
                </label>
              ))}
              {others.length === 0 && !loading ? <p className="text-body text-text-muted">{t('marketing.approval.noOthers')}</p> : null}
            </div>
            <Label htmlFor="approval-message">{t('marketing.approval.message')}</Label>
            <Textarea id="approval-message" rows={2} value={message} onChange={(e) => setMessage(e.target.value)} />
            <div className="flex justify-end">
              <Button variant="primary" disabled={chosen.length === 0} onClick={() => void ask()} data-testid="approval-send">
                <Icon icon={Send} size="sm" />
                {t('marketing.approval.send')}
              </Button>
            </div>
          </fieldset>
          <form
            className="flex flex-col gap-2 border-t border-border pt-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (email.trim()) void makeLink();
            }}
          >
            <Label htmlFor="review-link-email">{t('marketing.approval.outside')}</Label>
            <div className="flex gap-2">
              <Input id="review-link-email" type="email" placeholder={t('marketing.approval.outsideEmail')} value={email} onChange={(e) => setEmail(e.target.value)} />
              <Button type="submit" disabled={!email.trim()} data-testid="review-link-make">
                {t('marketing.approval.makeLink')}
              </Button>
            </div>
            {link ? <CopyLine value={link} testId="review-link-url" /> : null}
          </form>
          {error ? <Notice tone="danger" title={error} /> : null}
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function CopyLine({ value, testId }: { value: string; testId?: string }) {
  const { t } = useApp();
  const [copied, setCopied] = useState(false);
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-md border border-border bg-surface-subtle px-2 py-1">
      <Mono className="min-w-0 flex-1 truncate" data-testid={testId}>
        {value}
      </Mono>
      <Button
        size="sm"
        variant="ghost"
        onClick={() =>
          void navigator.clipboard.writeText(value).then(
            () => setCopied(true),
            () => setCopied(false),
          )
        }
      >
        <Icon icon={copied ? Check : Copy} size="sm" />
        {copied ? t('marketing.copied') : t('marketing.copy')}
      </Button>
    </div>
  );
}
