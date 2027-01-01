// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Textarea } from '@mados/ui';
import { ExternalLink, SquareKanban } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { Ticket } from '../../conversations/types.ts';
import { useChange } from '../../records/page/side-cards.tsx';
import { LinearIssueDetails, LinearIssuePlace, linearIssueOf, useLinearConnections } from '../../shared/linear-issue.tsx';

type Issue = ToolOutput<'linear.issues.list'>['issues'][number];

const TOOLS = ['linear.issues.list', 'linear.issues.create', 'linear.connections.list'] as const;
const TONE: Readonly<Record<string, 'success' | 'accent'>> = { completed: 'success', started: 'accent' };

export function TicketLinear({ ticket }: { ticket: Ticket }) {
  const { allowed } = useAllowed(TOOLS);
  return allowed?.has('linear.issues.list') && allowed.has('linear.connections.list') ? <Issues ticket={ticket} mayCreate={allowed.has('linear.issues.create')} /> : null;
}

function Issues({ ticket, mayCreate }: { ticket: Ticket; mayCreate: boolean }) {
  const { t } = useApp();
  const [creating, setCreating] = useState(false);
  const issues = useToolQuery('linear.issues.list', { ticketId: ticket.id }).data?.issues;
  const { connections } = useLinearConnections();
  if (!issues) return null;
  const free = connections.filter((one) => one.teams.length > 0 && !issues.some((issue) => issue.connectionId === one.id && !issue.deleted));
  const canCreate = mayCreate && free.length > 0;
  if (issues.length === 0 && !canCreate) return null;
  return (
    <div className="flex min-w-0 flex-col gap-1 text-small text-text-muted" data-testid="ticket-linear">
      {t('helpdesk.ticket.linear')}
      <div className="flex min-h-8 flex-wrap items-center gap-x-4 gap-y-2">
        {issues.map((issue) => (
          <IssueLine key={issue.id} issue={issue} />
        ))}
        {canCreate ? (
          <Button variant="secondary" onClick={() => setCreating(true)} data-testid="ticket-linear-create">
            <Icon icon={SquareKanban} size="sm" />
            {t('helpdesk.ticket.linear.create')}
          </Button>
        ) : null}
      </div>
      {creating ? <CreateIssue ticket={ticket} connectionId={free.length === 1 ? (free[0]?.id ?? '') : ''} team={free.length === 1 && free[0]?.teams.length === 1 ? (free[0].teams[0] ?? '') : ''} onClose={() => setCreating(false)} /> : null}
    </div>
  );
}

function IssueLine({ issue }: { issue: Issue }) {
  const { t } = useApp();
  return (
    <span className="flex items-center gap-2" data-testid="ticket-linear-issue">
      <a href={issue.link} target="_blank" rel="noreferrer" className="flex items-center gap-1 text-body-medium text-text hover:underline">
        {issue.number}
        <Icon icon={ExternalLink} size="xs" className="text-text-muted" />
      </a>
      <Badge tone={issue.deleted ? 'neutral' : (TONE[issue.statusKind] ?? 'neutral')}>{issue.deleted ? t('helpdesk.ticket.linear.deleted') : issue.status}</Badge>
    </span>
  );
}

function CreateIssue({ ticket, connectionId, team, onClose }: { ticket: Ticket; connectionId: string; team: string; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const [issue, setIssue] = useState(() => linearIssueOf({ connectionId, team, title: ticket.subject }));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [saving, setSaving] = useState(false);
  const edit = (next: Partial<typeof issue>) => setIssue((now) => ({ ...now, ...next }));
  const create = async () => {
    setError(null);
    setSaving(true);
    const { title, description, priority, ...rest } = issue;
    const made = await change({
      tool: 'linear.issues.create',
      input: { ...rest, ticketId: ticket.id, ...(title.trim() ? { title: title.trim() } : {}), ...(description.trim() ? { description } : {}), ...(priority ? { priority } : {}) },
      done: (created) => t('helpdesk.ticket.linear.created', { number: created.number }),
      after: () => api.cache.invalidate('linear.issues.list'),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setSaving(false);
    if (made) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('helpdesk.ticket.linear.create')} closeLabel={t('shell.close')} data-testid="ticket-linear-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void create();
          }}
        >
          {error ? <Notice tone="danger" title={t('helpdesk.ticket.linear.refused')} description={error.message} /> : null}
          <LinearIssuePlace issue={issue} onChange={edit} />
          <FieldRow label={t('shared.linear.title')} htmlFor="linear-title">
            <Input id="linear-title" value={issue.title} maxLength={250} onChange={(e) => edit({ title: e.target.value })} data-testid="linear-title" />
          </FieldRow>
          <FieldRow label={t('shared.linear.description')} htmlFor="linear-description">
            <Textarea id="linear-description" rows={4} value={issue.description} onChange={(e) => edit({ description: e.target.value })} data-testid="linear-description" />
          </FieldRow>
          <LinearIssueDetails issue={issue} onChange={edit} />
          <div className="flex justify-end gap-2 pt-3">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={saving || issue.connectionId === '' || issue.team === ''} data-testid="ticket-linear-save">
              {t('helpdesk.ticket.linear.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
