// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, Mono, Notice, PageHeader, Skeleton } from '@mados/ui';
import { CheckCheck } from 'lucide-react';
import { useState } from 'react';
import { useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { actionWords } from '../shared/actions.ts';
import { SelectionView, type ApprovalSelection } from '../shared/approval-selection.tsx';
import { ReadNotice } from '../settings/access.tsx';
import type { MessageKey } from '../i18n/translator.ts';

interface Approval {
  id: string;
  status: 'waiting' | 'approved' | 'rejected' | 'used' | 'expired' | 'withdrawn';
  tool: string;
  count: number | null;
  input: unknown;
  inputHidden: boolean;
  summary: string;
  reason: string;
  subAccountId?: string | null;
  amount: { amountMicros: number; currency: string; description: string } | null;
  selection?: ApprovalSelection | null;
  createdAt: string;
  expiresAt: string;
  requestedBy: { kind: string; id: string };
  requester?: { assistant: string | null; person: string | null } | null;
  decider?: string | null;
  decidedAt: string | null;
  decisionReason: string | null;
}

const REQUESTER_WORDS: Readonly<Record<string, MessageKey>> = {
  user: 'activity.principal.user',
  'connected-assistant': 'activity.principal.connected-assistant',
  'in-app-assistant': 'activity.principal.in-app-assistant',
  'live-ai-agent': 'activity.principal.live-ai-agent',
  routine: 'activity.principal.routine',
  'workflow-ai-step': 'activity.principal.workflow-ai-step',
  workflow: 'activity.principal.workflow',
  app: 'activity.principal.app',
};

function addressesIn(input: unknown): string[] {
  if (typeof input !== 'object' || input === null) return [];
  const value = input as Record<string, unknown>;
  const out: string[] = [];
  for (const key of ['to', 'cc', 'bcc']) {
    const given = value[key];
    for (const one of Array.isArray(given) ? given : [given]) if (typeof one === 'string' && one.trim() !== '' && !out.includes(one)) out.push(one);
  }
  return out;
}

function recordIdsOf(input: unknown): string[] {
  if (typeof input !== 'object' || input === null) return [];
  const value = input as Record<string, unknown>;
  const ids = value['ids'] ?? value['recordIds'] ?? value['contactIds'];
  return Array.isArray(ids) ? ids.filter((id): id is string => typeof id === 'string') : typeof value['id'] === 'string' ? [value['id']] : [];
}

function conversationIn(input: unknown): string | null {
  if (typeof input !== 'object' || input === null) return null;
  const id = (input as Record<string, unknown>)['conversationId'];
  return typeof id === 'string' ? id : null;
}

function ConversationContact({ id }: { id: string }) {
  const conversation = useToolQuery('conversations.get', { id });
  const contactId = conversation.data?.contactId ?? null;
  const contact = useToolQuery('contacts.get', contactId === null ? null : { id: contactId });
  const name = contact.data ? [contact.data.firstName, contact.data.lastName].filter(Boolean).join(' ') || contact.data.email || contact.data.phone || '' : '';
  return name ? <span data-testid="approval-conversation-contact">{name}</span> : null;
}

export function ApprovalRequest({ approval }: { approval: Approval }) {
  const { t, format } = useApp();
  const api = useApi();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const ids = recordIdsOf(approval.input);
  const { session } = useSession();
  const place = approval.subAccountId ? (session?.subAccounts.find((c) => c.id === approval.subAccountId)?.name ?? null) : null;
  const waiting = approval.status === 'waiting';
  const who = approval.requester?.assistant ?? t(REQUESTER_WORDS[approval.requestedBy.kind] ?? 'activity.principal.agent');
  const asker = approval.requester?.person ? t('approvals.askedByFor', { who, person: approval.requester.person }) : t('approvals.askedBy', { who });
  const recipients = addressesIn(approval.input);
  const conversation = approval.inputHidden ? null : conversationIn(approval.input);
  const decidedWhen = approval.decidedAt ? format.dateTime(new Date(approval.decidedAt)) : null;
  const decided = (() => {
    if (approval.status === 'expired') return t('approvals.expiredOn', { when: format.dateTime(new Date(approval.expiresAt)) });
    if (approval.status === 'withdrawn') return t('approvals.withdrawnByAsker');
    if (waiting || decidedWhen === null) return null;
    const rejected = approval.status === 'rejected';
    if (approval.decider) return t(rejected ? 'approvals.rejectedBy' : 'approvals.approvedBy', { name: approval.decider, when: decidedWhen });
    return t(rejected ? 'approvals.rejectedOn' : 'approvals.approvedOn', { when: decidedWhen });
  })();
  const decide = async (decision: 'approve' | 'reject') => {
    setBusy(true);
    setProblem(null);
    try {
      await api.change('approvals.decide', { id: approval.id, decision });
      api.cache.invalidate('approvals.list', 'approvals.get', 'needs-attention.list');
    } catch (caught) {
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card data-testid="approval" data-approval-id={approval.id} data-status={approval.status}>
      <div className="flex flex-col gap-3 p-4">
        <div className="flex min-w-0 flex-col gap-0.5">
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-body-medium text-text" data-testid="approval-summary">
              {approval.count === null ? actionWords(approval.tool) : t('approvals.heading', { action: actionWords(approval.tool), count: approval.count })}
            </p>
            {approval.status === 'used' ? <Badge tone="success">{t('approvals.status.used')}</Badge> : null}
          </div>
          {place ? <p className="text-small text-text-secondary">{place}</p> : null}
          <p className="text-small text-text-secondary" data-testid="approval-asker">
            {asker}
          </p>
          {waiting ? <p className="text-small text-text-muted">{approval.reason}</p> : null}
        </div>
        <dl className="grid grid-cols-1 gap-x-4 gap-y-1 text-small sm:grid-cols-4">
          {approval.selection ? (
            <>
              <dt className="text-text-muted">{t('approvals.action')}</dt>
              <dd className="text-text sm:col-span-3" data-testid="approval-action">
                <SelectionView selection={approval.selection} fallbackAction={actionWords(approval.tool)} />
              </dd>
            </>
          ) : null}
          {ids.length && !approval.selection ? (
            <>
              <dt className="text-text-muted">{t('approvals.records', { count: ids.length })}</dt>
              <dd className="flex max-h-40 flex-wrap gap-1 overflow-y-auto sm:col-span-3" data-testid="approval-records">
                {ids.map((id) => (
                  <Mono key={id} className="rounded-sm bg-chip px-1 text-mono-small">
                    {id.slice(0, 8)}
                  </Mono>
                ))}
              </dd>
            </>
          ) : null}
          {recipients.length || conversation !== null ? (
            <>
              <dt className="text-text-muted">{t('approvals.to')}</dt>
              <dd className="flex flex-wrap gap-x-2 break-words text-text sm:col-span-3" data-testid="approval-recipients">
                {conversation !== null ? <ConversationContact id={conversation} /> : null}
                {recipients.length ? <span>{format.list(recipients)}</span> : null}
              </dd>
            </>
          ) : null}
          {approval.amount ? (
            <>
              <dt className="text-text-muted">{t('approvals.cost')}</dt>
              <dd className="text-text sm:col-span-3">
                <Mono>{format.micros(approval.amount.amountMicros, approval.amount.currency)}</Mono> {approval.amount.description}
              </dd>
            </>
          ) : null}
          {waiting ? (
            <>
              <dt className="text-text-muted">{t('approvals.expires')}</dt>
              <dd className="text-text sm:col-span-3">
                <Mono>{format.dateTime(new Date(approval.expiresAt))}</Mono>
              </dd>
            </>
          ) : null}
          {decided ? (
            <>
              <dt className="text-text-muted">{t('approvals.decision')}</dt>
              <dd className="text-text sm:col-span-3" data-testid="approval-decided">
                {decided}
              </dd>
            </>
          ) : null}
          {decided && approval.decisionReason ? (
            <>
              <dt className="text-text-muted">{t('approvals.why')}</dt>
              <dd className="text-text sm:col-span-3">{approval.decisionReason}</dd>
            </>
          ) : null}
        </dl>
        {approval.inputHidden ? <p className="text-small text-text-muted">{t('approvals.hidden')}</p> : null}
        {problem ? <Notice tone="danger" title={t('approvals.refused')} description={problem} /> : null}
        {approval.status === 'waiting' ? (
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" disabled={busy} onClick={() => void decide('reject')} data-testid="approval-reject">
              {t('approvals.reject')}
            </Button>
            <Button variant="primary" disabled={busy} onClick={() => void decide('approve')} data-testid="approval-approve">
              {t('approvals.approve')}
            </Button>
          </div>
        ) : null}
      </div>
    </Card>
  );
}

export function ApprovalsPage() {
  const { t } = useApp();
  const [waiting, setWaiting] = useState(true);
  const list = useToolQuery('approvals.list', waiting ? { status: 'waiting', limit: 100 } : { limit: 100 });
  return (
    <div className="flex flex-col" data-testid="approvals-page" data-protected="">
      <PageHeader
        title={t('approvals.title')}
        actions={
          <Button variant="ghost" size="sm" onClick={() => setWaiting((w) => !w)} aria-pressed={!waiting} data-testid="approvals-all">
            {waiting ? t('approvals.showAll') : t('approvals.showWaiting')}
          </Button>
        }
      />
      <div className="flex max-w-180 flex-col gap-3 px-4 py-4 md:px-6">
        {list.error ? <ReadNotice title={t('approvals.readError')} error={list.error} /> : null}
        {!list.data && !list.error ? <Skeleton className="h-24 w-full" /> : null}
        {list.data && list.data.approvals.length === 0 ? <EmptyState icon={CheckCheck} title={t('approvals.empty')} /> : null}
        {list.data?.approvals.map((a) => <ApprovalRequest key={a.id} approval={a} />)}
      </div>
    </div>
  );
}
