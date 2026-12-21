// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Notice, PageHeader, Skeleton } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { Plus, Workflow } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { NameDialog } from './list-dialogs.tsx';
import { CursorPager, useCursorPages } from './list-parts.tsx';

const LIST_INPUT = { limit: 50 };
const CREATE = ['workflows.create'] as const;

export function AgencyWorkflows() {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const pages = useCursorPages(LIST_INPUT);
  const list = useToolQuery('workflows.list', { ...LIST_INPUT, ...pages.cursorInput });
  const { may, probe } = useMay(CREATE);
  const [creating, setCreating] = useState(false);
  const create = async (name: string) => {
    try {
      const { data } = await api.change('workflows.create', { name, type: 'marketing' });
      api.cache.invalidate('workflows.list');
      await navigate({ to: '/agency/workflows/$workflowId', params: { workflowId: data.id } });
      return null;
    } catch (error) {
      return error instanceof ToolCallError ? error : new ToolCallError({ code: 'internal', message: String(error) });
    }
  };
  return (
    <div className="flex min-h-full flex-col" data-testid="workflows-list">
      {probe}
      <PageHeader title={t('automation.list.title')} actions={mayShow(may, 'workflows.create') && (
        <Button variant="primary" onClick={() => setCreating(true)} data-testid="create-workflow">
          <Icon icon={Plus} size="sm" />{t('automation.list.create')}
        </Button>
      )} />
      <div className="flex flex-col gap-3 p-6">
        {list.error && <Notice tone="danger" title={t('automation.list.readError')} description={list.error.message}
          action={<Button onClick={() => void list.refresh()}>{t('records.retry')}</Button>} />}
        {list.loading && !list.data && <Skeleton className="h-12 w-full" />}
        {list.data && (list.data.workflows.length === 0
          ? <EmptyState icon={Workflow} title={t('automation.list.empty')} />
          : <ul className="divide-y divide-border rounded-md border border-border">
              {list.data.workflows.map((workflow) => (
                <li key={workflow.id}>
                  <Link to="/agency/workflows/$workflowId" params={{ workflowId: workflow.id }} className="flex items-center justify-between gap-3 p-3 hover:bg-surface-hover">
                    <span className="truncate text-body-medium text-text">{workflow.name}</span>
                    <Badge>{t(`automation.status.${workflow.status}`)}</Badge>
                  </Link>
                </li>
              ))}
            </ul>)}
        <CursorPager pages={pages} cursor={list.data?.cursor} testId="workflow-pager" />
      </div>
      <NameDialog open={creating} title={t('automation.list.createTitle')} label={t('automation.list.name')} initial=""
        submit={t('automation.list.createSubmit')} onClose={() => setCreating(false)} onDone={create} testId="new-workflow-dialog" />
    </div>
  );
}
