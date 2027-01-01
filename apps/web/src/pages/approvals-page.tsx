// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, EmptyState, Mono, Notice, PageHeader, Skeleton } from '@mados/ui';
import { CheckCheck } from 'lucide-react';
import { useState } from 'react';
import { useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { actionWords, saysAmount } from '../shared/actions.ts';
import { ActionDetails, type ActionDetail } from '../shared/action-details.tsx';
import { namesSaid, SelectionView, type ApprovalSelection } from '../shared/approval-selection.tsx';
import { AccountScope, useStaff } from '../shell/scope.tsx';
import { ReadNotice } from '../settings/access.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { AppLink } from '../account/parts.tsx';
import { pageOfKind } from '../records/routes.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { Pager, useCursorPages } from '../shared/pages.tsx';
import { ApprovalButtons, type WorkflowApproval } from '../shared/workflow-approval.tsx';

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
  button?: string | undefined;
  note?: string | null | undefined;
  details?: readonly ActionDetail[] | undefined;
  createdAt: string;
  expiresAt: string;
  requestedBy: { kind: string; id: string };
  requester?: { assistant: string | null; person: string | null } | null;
  decider?: string | null;
  decidedAt: string | null;
  decisionReason: string | null;
  step?: WorkflowApproval;
}

const ofStep = (step: WorkflowApproval): Approval => ({
  ...step,
  step,
  summary: step.subject,
  button: '',
  requester: { assistant: step.workflowName, person: null },
  requestedBy: { kind: 'workflow', id: step.workflowId },
  expiresAt: step.expiresAt ?? step.createdAt,
  decisionReason: step.comment,
  tool: '',
  count: null,
  input: null,
  inputHidden: false,
  reason: '',
  amount: null,
});

function AboutRecord({ step }: { step: WorkflowApproval }) {
  const page = step.record ? pageOfKind(step.record.kind) : null;
  if (!step.record || !page) return step.recordName;
  return (
    <AppLink className="text-text-accent hover:underline" href={page.replace('$subAccountId', step.subAccountId).replace('$recordId', step.record.id)}>
      {step.recordName}
    </AppLink>
  );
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

export function ApprovalRequest({ approval }: { approval: Approval }) {
  const { t, format } = useApp();
  const api = useApi();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const { session } = useSession();
  const place = approval.subAccountId ? (session?.subAccounts.find((c) => c.id === approval.subAccountId)?.name ?? null) : null;
  const waiting = approval.status === 'waiting';
  const who = approval.requester?.assistant ?? t(REQUESTER_WORDS[approval.requestedBy.kind] ?? 'activity.principal.agent');
  const asker = approval.requester?.person ? t('approvals.askedByFor', { who, person: approval.requester.person }) : t('approvals.askedBy', { who });
  const summary = approval.button !== undefined ? approval.summary : approval.count === null ? actionWords(approval.tool, t) : t('approvals.heading', { action: actionWords(approval.tool, t), count: approval.count });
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
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card data-testid="approval" data-approval-id={approval.id} data-status={approval.status}>
      <div className="flex flex-col gap-3 p-4">
        <div className="flex min-w-0 flex-col gap-0.5">
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-body-medium text-text wrap-anywhere" data-testid="approval-summary">
              {summary}
            </p>
            {approval.status === 'used' ? <Badge tone="success">{t('approvals.status.used')}</Badge> : null}
          </div>
          {place ? <p className="text-small text-text-secondary">{place}</p> : null}
          <p className="text-small text-text-secondary" data-testid="approval-asker">
            {asker}
          </p>
          {waiting && approval.reason ? <p className="text-small text-text-muted">{approval.reason}</p> : null}
          {waiting && approval.note ? (
            <p className="text-small text-warning" data-testid="approval-note">
              {approval.note}
            </p>
          ) : null}
        </div>
        <dl className="grid grid-cols-1 gap-x-4 gap-y-1 text-small sm:grid-cols-4">
          {approval.step?.recordName ? (
            <>
              <dt className="text-text-muted">{t('approvals.about')}</dt>
              <dd className="text-text wrap-anywhere sm:col-span-3" data-testid="approval-about">
                <AboutRecord step={approval.step} />
              </dd>
            </>
          ) : null}
          {waiting && approval.step && approval.step.approvers.length > 1 ? (
            <>
              <dt className="text-text-muted">{t('approvals.asked')}</dt>
              <dd className="text-text sm:col-span-3">{format.list(approval.step.approvers)}</dd>
            </>
          ) : null}
          {approval.selection && !namesSaid(approval.selection, summary) ? (
            <>
              <dt className="text-text-muted">{t('approvals.records', { count: approval.selection.count })}</dt>
              <dd className="text-text sm:col-span-3" data-testid="approval-records">
                <SelectionView selection={approval.selection} said={summary} />
              </dd>
            </>
          ) : null}
          {approval.details ? <ActionDetails details={approval.details} /> : null}
          {approval.amount && !saysAmount(summary, format.micros(approval.amount.amountMicros, approval.amount.currency)) ? (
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
              <dd className="text-text wrap-anywhere sm:col-span-3">{approval.decisionReason}</dd>
            </>
          ) : null}
        </dl>
        {approval.inputHidden && approval.details === undefined ? <p className="text-small text-text-muted">{t('approvals.hidden')}</p> : null}
        {problem ? <Notice tone="danger" title={t('approvals.refused')} description={problem} /> : null}
        {waiting && approval.step ? (
          <ApprovalButtons id={approval.id} seen={approval.step.seen} subAccountId={approval.step.subAccountId} withComment />
        ) : waiting ? (
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" disabled={busy} onClick={() => void decide('reject')} data-testid="approval-reject">
              {t('approvals.reject')}
            </Button>
            <Button variant="primary" disabled={busy} onClick={() => void decide('approve')} data-testid="approval-approve">
              {approval.button ?? t('approvals.approve')}
            </Button>
          </div>
        ) : null}
      </div>
    </Card>
  );
}

export function ApprovalsPage() {
  const single = isSingleBusiness(useSession().session);
  const { staff, probe } = useStaff();
  if (!single) return <Approvals />;
  return (
    <>
      {probe}
      {staff === true ? (
        <AccountScope>
          <Approvals />
        </AccountScope>
      ) : staff === false ? (
        <Approvals />
      ) : null}
    </>
  );
}

const LISTS = ['approvals.list', 'workflows.approvals.list'] as const;
type Cursors = [string | null, string | null];

function Approvals() {
  const { t } = useApp();
  const { may, probe } = useMay(LISTS);
  const [waiting, setWaiting] = useState(true);
  const pages = useCursorPages(String(waiting));
  const [askedFrom, stepsFrom] = pages.cursor === undefined ? [undefined, undefined] : (JSON.parse(pages.cursor) as Cursors);
  const input = (tool: string, from: string | null | undefined) =>
    may === undefined || !mayShow(may, tool) || from === null ? null : { ...(waiting ? { status: 'waiting' as const } : {}), limit: 100, ...(from ? { cursor: from } : {}) };
  const askedInput = input(LISTS[0], askedFrom);
  const stepsInput = input(LISTS[1], stepsFrom);
  const asked = useToolQuery('approvals.list', askedInput);
  const steps = useToolQuery('workflows.approvals.list', stepsInput);
  const loaded = may !== undefined && (askedInput === null || asked.data !== undefined) && (stepsInput === null || steps.data !== undefined);
  const error = asked.error ?? steps.error;
  const next: Cursors = [askedInput ? (asked.data?.cursor ?? null) : null, stepsInput ? (steps.data?.cursor ?? null) : null];
  const rows: Approval[] = [...((askedInput && asked.data?.approvals) || []), ...((stepsInput && steps.data?.requests) || []).map(ofStep)].sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
  return (
    <div className="flex flex-col" data-testid="approvals-page" data-protected="">
      {probe}
      <PageHeader
        title={t('approvals.title')}
        actions={
          <Button variant="ghost" size="sm" onClick={() => setWaiting((w) => !w)} aria-pressed={!waiting} data-testid="approvals-all">
            {waiting ? t('approvals.showAll') : t('approvals.showWaiting')}
          </Button>
        }
      />
      <div className="flex max-w-180 flex-col gap-3 px-4 py-4 md:px-6">
        {error ? <ReadNotice title={t('approvals.readError')} error={error} /> : null}
        {!loaded && !error ? <Skeleton className="h-24 w-full" /> : null}
        {loaded && rows.length === 0 ? <EmptyState icon={CheckCheck} title={t('approvals.empty')} /> : null}
        {rows.map((a) => (
          <ApprovalRequest key={a.id} approval={a} />
        ))}
        <Pager page={pages.page} nextCursor={next.some((cursor) => cursor !== null) ? JSON.stringify(next) : null} onNext={pages.next} onPrevious={pages.previous} testId="list-pages" />
      </div>
    </div>
  );
}
