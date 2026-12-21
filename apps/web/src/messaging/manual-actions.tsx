// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, EmptyState, Icon, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { CheckCircle2, MessageSquareMore, Phone, Play, SkipForward } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ContactLabel } from '../conversations/contact-name.tsx';
import { useConversationChange } from '../conversations/change.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { useContactPage } from '../shared/contact-page.ts';
import { PersonName, PersonPicker } from '../shared/people.tsx';
import { useToast } from '../shell/toasts.tsx';
import { useDial } from './phone/dial.ts';

type Action = ToolOutput<'conversations.manual-actions.list'>['actions'][number];
type Status = 'pending' | 'done' | 'skipped';
const STATUSES: readonly Status[] = ['pending', 'done', 'skipped'];
const ANY = 'any';
const READS = ['conversations.manual-actions.list'] as const;

function Runner({ actions: listed, subAccountId, onClose }: { actions: readonly Action[]; subAccountId: string; onClose: () => void }) {
  const [actions] = useState(listed);
  const contacts = useContactPage(actions.map(action => action.contactId));
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const run = useConversationChange();
  const dial = useDial();
  const [at, setAt] = useState(0);
  const action = actions[at];
  const [words, setWords] = useState(action?.message ?? '');
  const [busy, setBusy] = useState(false);
  const next = () => {
    const n = at + 1;
    setAt(n);
    setWords(actions[n]?.message ?? '');
    if (n >= actions.length) onClose();
  };
  if (!action) return null;
  const settle = async (tool: 'conversations.manual-actions.complete' | 'conversations.manual-actions.skip') => {
    const done = await run(tool, { id: action.id }, tool === 'conversations.manual-actions.complete' ? t('messaging.manual.marked') : t('messaging.manual.skipped'));
    if (done) next();
  };
  const sendText = async () => {
    setBusy(true);
    try {
      await api.call('conversations.send', { contactId: action.contactId, channel: 'sms', body: words });
      api.cache.invalidate(...READS);
      await settle('conversations.manual-actions.complete');
    } catch (error) {
      toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.manual.runTitle', { n: at + 1, of: actions.length })} closeLabel={t('shell.close')} data-testid="manual-runner">
        <div className="flex flex-col gap-4">
          <div className="flex items-center justify-between gap-2">
            <span className="flex items-center gap-2 text-heading text-text">
              <Icon icon={action.kind === 'call' ? Phone : MessageSquareMore} size="md" className="text-text-muted" />
              <ContactLabel row={contacts.rows.get(action.contactId)} loading={contacts.loading} />
            </span>
            <Button size="sm" variant="ghost" asChild>
              <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: action.contactId }}>
                {t('messaging.manual.openContact')}
              </Link>
            </Button>
          </div>
          {action.kind === 'call' ? (
            <Button variant="primary" className="w-fit" onClick={() => dial({ contactId: action.contactId })} data-testid="manual-call">
              <Icon icon={Phone} size="sm" />
              {t('messaging.manual.call')}
            </Button>
          ) : (
            <div className="flex flex-col gap-2">
              <Textarea rows={4} value={words} onChange={(e) => setWords(e.target.value)} aria-label={t('messaging.manual.text')} data-testid="manual-text" />
              <Button variant="primary" className="w-fit" disabled={busy || !words.trim()} onClick={() => void sendText()} data-testid="manual-send">
                <Icon icon={MessageSquareMore} size="sm" />
                {t('messaging.manual.send')}
              </Button>
            </div>
          )}
          <div className="flex flex-wrap justify-end gap-2 border-t border-border pt-3">
            <Button variant="ghost" onClick={() => void settle('conversations.manual-actions.skip')} data-testid="manual-runner-skip">
              <Icon icon={SkipForward} size="sm" />
              {t('messaging.manual.skip')}
            </Button>
            <Button variant="ghost" onClick={next} data-testid="manual-runner-next">
              {t('messaging.manual.next')}
            </Button>
            {action.kind === 'call' ? (
              <Button variant="secondary" onClick={() => void settle('conversations.manual-actions.complete')} data-testid="manual-runner-done">
                <Icon icon={CheckCircle2} size="sm" />
                {t('messaging.manual.done')}
              </Button>
            ) : null}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function ManualActions({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const run = useConversationChange();
  const [status, setStatus] = useState<Status>('pending');
  const [kind, setKind] = useState<'call' | 'sms' | typeof ANY>(ANY);
  const [workflowId, setWorkflowId] = useState<string>(ANY);
  const [assignee, setAssignee] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const list = useToolQuery('conversations.manual-actions.list', {
    status,
    limit: 200,
    ...(kind === ANY ? {} : { kind }),
    ...(workflowId === ANY ? {} : { workflowId }),
    ...(assignee === null ? {} : { assigneeId: assignee }),
  });
  const workflows = useToolQuery('workflows.list', { limit: 200 });
  const names = new Map((workflows.data?.workflows ?? []).map((w) => [w.id, w.name]));
  const actions = list.data?.actions ?? [];
  const contacts = useContactPage(actions.map(action => action.contactId));
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-4 p-4 md:p-6" data-testid="manual-actions">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 className="sr-only">{t('messaging.tab.manualActions')}</h2>
        </div>
        <Button variant="primary" disabled={status !== 'pending' || actions.length === 0} onClick={() => setRunning(true)} data-testid="manual-start">
          <Icon icon={Play} size="sm" />
          {t('messaging.manual.start')}
        </Button>
      </div>
      <Card className="flex-row flex-wrap items-center gap-2 p-3">
        <div role="group" aria-label={t('messaging.manual.status')} className="flex gap-0.5 rounded-md bg-chip p-0.5">
          {STATUSES.map((s) => (
            <Button key={s} size="sm" variant="ghost" aria-pressed={status === s} className={cn('h-control-sm px-2.5', status === s && 'bg-surface text-text shadow-xs hover:bg-surface')} onClick={() => setStatus(s)} data-testid={`manual-status-${s}`}>
              {t(`messaging.manual.status.${s}` as MessageKey)}
            </Button>
          ))}
        </div>
        <Select value={kind} onValueChange={(v) => setKind(v as 'call' | 'sms' | typeof ANY)}>
          <SelectTrigger className="w-40" aria-label={t('messaging.manual.type')} data-testid="manual-kind">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ANY}>{t('messaging.manual.anyType')}</SelectItem>
            <SelectItem value="call">{t('messaging.manual.kind.call')}</SelectItem>
            <SelectItem value="sms">{t('messaging.manual.kind.sms')}</SelectItem>
          </SelectContent>
        </Select>
        <Select value={workflowId} onValueChange={setWorkflowId}>
          <SelectTrigger className="w-56" aria-label={t('messaging.manual.workflow')} data-testid="manual-workflow">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ANY}>{t('messaging.manual.anyWorkflow')}</SelectItem>
            {(workflows.data?.workflows ?? []).map((w) => (
              <SelectItem key={w.id} value={w.id}>
                {w.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <div className="w-56">
          <PersonPicker value={assignee} onChange={setAssignee} label={t('messaging.manual.assignee')} placeholder={t('messaging.manual.anyone')} clearable />
        </div>
      </Card>
      {list.error ? <Notice tone="danger" title={t('messaging.manual.error')} description={list.error.message} /> : null}
      {!list.data && !list.error ? (
        <Skeleton className="h-40 w-full" />
      ) : actions.length === 0 ? (
        <EmptyState icon={CheckCircle2} title={status === 'pending' ? t('messaging.manual.allDone') : t('messaging.manual.none')} data-testid="manual-empty" />
      ) : (
        <Card className="overflow-hidden p-0">
          <Table data-testid="manual-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('messaging.manual.contact')}</TableHead>
                <TableHead>{t('messaging.manual.workflow')}</TableHead>
                <TableHead>{t('messaging.manual.assignee')}</TableHead>
                <TableHead>{t('messaging.manual.type')}</TableHead>
                <TableHead>{t('messaging.manual.added')}</TableHead>
                <TableHead className="text-end">
                  <span className="sr-only">{t('messaging.manual.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {actions.map((a) => (
                <TableRow key={a.id} data-testid="manual-row">
                  <TableCell>
                    <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: a.contactId }} className="text-text hover:underline">
                      <ContactLabel row={contacts.rows.get(a.contactId)} loading={contacts.loading} />
                    </Link>
                  </TableCell>
                  <TableCell className="text-text-secondary">{a.workflowId ? (names.get(a.workflowId) ?? t('messaging.manual.aWorkflow')) : '—'}</TableCell>
                  <TableCell className="text-text-secondary">{a.assigneeId ? <PersonName userId={a.assigneeId} /> : t('messaging.manual.anyone')}</TableCell>
                  <TableCell>
                    <Badge tone={a.kind === 'call' ? 'accent' : 'neutral'}>{t(`messaging.manual.kind.${a.kind}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta text-text-muted">{format.dateTime(new Date(a.createdAt))}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    {a.status === 'pending' ? (
                      <span className="inline-flex gap-1">
                        <Button size="sm" variant="ghost" onClick={() => void run('conversations.manual-actions.complete', { id: a.id }, t('messaging.manual.marked'))} data-testid="manual-done">
                          {t('messaging.manual.done')}
                        </Button>
                        <Button size="sm" variant="ghost" onClick={() => void run('conversations.manual-actions.skip', { id: a.id }, t('messaging.manual.skipped'))} data-testid="manual-skip">
                          {t('messaging.manual.skip')}
                        </Button>
                      </span>
                    ) : (
                      <span className="text-small text-text-muted">{a.doneBy ? <PersonName userId={a.doneBy} /> : null}</span>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </Card>
      )}
      {running ? <Runner actions={actions} subAccountId={subAccountId} onClose={() => setRunning(false)} /> : null}
    </div>
  );
}

export function ManualActionsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations/manual-actions' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <ManualActions key={subAccountId} subAccountId={subAccountId} />;
}
