// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Notice } from '@mados/ui';
import { useState } from 'react';
import { forgetUnobservedEverywhere, useApi, useScopedApi } from '../api/api-context.tsx';
import { errorOf } from '../api/tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

export type WorkflowApproval = ToolOutput<'workflows.approvals.list'>['requests'][number];

const REFRESH = ['workflows.approvals.list', 'needs-attention.list', 'workflows.enrollments.get', 'workflows.enrollments.list', 'workflows.logs.list'] as const;

export function ApprovalButtons({ id, seen, subAccountId, withComment = false }: { id: string; seen: string; subAccountId: string; withComment?: boolean }) {
  const { t } = useApp();
  const shown = useApi();
  const api = useScopedApi(shown.session, subAccountId);
  const [busy, setBusy] = useState(false);
  const [comment, setComment] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const decide = async (decision: 'approve' | 'reject') => {
    setBusy(true);
    setProblem(null);
    try {
      await api.change('workflows.approvals.decide', { id, seen, decision, ...(comment.trim() ? { comment: comment.trim() } : {}) });
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      shown.cache.invalidate(...REFRESH);
      forgetUnobservedEverywhere('workflows.approvals.list');
      forgetUnobservedEverywhere('needs-attention.list');
      setBusy(false);
    }
  };
  return (
    <div className="flex w-full flex-col gap-2" data-testid="workflow-approval-answer">
      {problem ? <Notice tone="danger" title={t('approvals.refused')} description={problem} /> : null}
      <div className="flex flex-wrap items-center justify-end gap-2">
        {withComment ? <Input className="min-w-40 flex-1" value={comment} maxLength={1000} onChange={(e) => setComment(e.target.value)} placeholder={t('approvals.comment')} aria-label={t('approvals.comment')} data-testid="workflow-approval-comment" /> : null}
        <Button size={withComment ? 'md' : 'sm'} variant="ghost" className="pointer-coarse:h-control" disabled={busy} onClick={() => void decide('reject')} data-testid="workflow-approval-reject">
          {t('approvals.reject')}
        </Button>
        <Button size={withComment ? 'md' : 'sm'} variant="primary" className="pointer-coarse:h-control" disabled={busy} onClick={() => void decide('approve')} data-testid="workflow-approval-approve">
          {t('approvals.approve')}
        </Button>
      </div>
    </div>
  );
}
