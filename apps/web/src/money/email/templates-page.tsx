// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice, PageHeader, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Code, LayoutTemplate, Mail, Plus, Type } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useCustomerWords } from '../../i18n/customer-words.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { TemplateField } from '../../shared/templates/template-picker.tsx';
import { blocksIn, errorOf, ReadState } from '../common.tsx';
import type { Block } from './blocks.tsx';
import { sourceStart, type SourceMode } from './source-editor.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { usePagedList } from '../../shared/pages.tsx';

export type Template = ToolOutput<'email-templates.list'>['templates'][number];

export const TEMPLATE_READS = ['email-templates.list', 'email-templates.get', 'email-templates.render'] as const;

export function EmailTemplatesScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="marketing" />;
  return <TemplatesList key={subAccountId} subAccountId={subAccountId} />;
}

function TemplatesList({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  const list = usePagedList('email-templates.list', { limit: 200 });
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/email-templates/$templateId', params: { subAccountId, templateId: id } });
  return (
    <div className="flex min-h-full flex-col" data-testid="email-templates">
      <PageHeader
        title={t('money.email.title')}
        actions={
          list.data && list.data.templates.length === 0 ? undefined : (
            <Button variant="primary" onClick={() => setCreating(true)} data-testid="new-template">
              <Icon icon={Plus} size="sm" />
              {t('money.email.new')}
            </Button>
          )
        }
      />
      <div className="px-6 pb-6">
        <ReadState
          query={list}
          empty={(d) => d.templates.length === 0}
          icon={Mail}
          emptyTitle={t('money.email.empty')}
          emptyAction={<Button variant="primary" onClick={() => setCreating(true)} data-testid="new-template">{t('money.email.new')}</Button>}
          testId="templates"
        >
          {(d) => (
            <Table data-testid="templates-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.email.name')}</TableHead>
                  <TableHead>{t('money.email.subject')}</TableHead>
                  <TableHead>{t('money.email.checks')}</TableHead>
                  <TableHead>{t('money.email.updated')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.templates.map((tpl) => {
                  const passed = tpl.checks.filter((c) => c.passed).length;
                  return (
                    <TableRow
                      key={tpl.id}
                      tabIndex={0}
                      className="cursor-pointer"
                      onClick={() => open(tpl.id)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') open(tpl.id);
                      }}
                      data-testid={`template-row-${tpl.name}`}
                    >
                      <TableCell className="text-body-medium">{tpl.name}</TableCell>
                      <TableCell className="text-text-secondary">{tpl.subject || '—'}</TableCell>
                      <TableCell>
                        <Badge tone={passed === tpl.checks.length ? 'success' : 'warning'}>{t('money.email.passed', { passed, total: tpl.checks.length })}</Badge>
                      </TableCell>
                      <TableCell>{format.dateTime(new Date(tpl.updatedAt))}</TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}
        </ReadState>
        {list.pager}
      </div>
      <CreateDialog open={creating} onClose={() => setCreating(false)} onMade={open} />
    </div>
  );
}

export function CreateDialog({ open, onClose, onMade, startName = '' }: { open: boolean; onClose: () => void; onMade: (id: string, subject: string) => void; startName?: string }) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const api = useApi();
  const [name, setName] = useState(startName);
  const [subject, setSubject] = useState('');
  const [start, setStart] = useState<TemplateCard | null>(null);
  const [way, setWay] = useState<'design' | SourceMode>('design');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const startingPoint = async (): Promise<{ document: Block[]; subject: string }> => {
    if (way !== 'design') return { document: sourceStart(way, forCustomers('money.email.source.startHeading')), subject: '' };
    if (start?.type === 'page-starter') {
      const { starters } = await api.call('builder.starters.list', { kind: 'email' });
      const starter = starters.find((s) => s.id === start.id);
      if (starter) return { document: blocksIn(starter.document.body), subject: starter.subject ?? '' };
    }
    if (start?.type === 'email') {
      const saved = await api.call('email-templates.get', { id: start.id });
      const document = blocksIn(saved.document);
      const only = document.length === 1 ? document[0] : undefined;
      return { document: only?.type === 'html' ? [{ ...only, props: { code: false, ...only.props } }] : document, subject: saved.subject };
    }
    return { document: [{ type: 'heading', props: { text: name.trim() } }, { type: 'text', props: { text: forCustomers('money.email.blankText') } }], subject: '' };
  };
  const make = async () => {
    setBusy(true);
    setError(null);
    try {
      const from = await startingPoint();
      const { data } = await api.change('email-templates.create', { name: name.trim(), subject: subject.trim() || from.subject, document: from.document });
      api.cache.invalidate('email-templates.list', 'templates.list');
      setName('');
      setSubject('');
      setStart(null);
      setWay('design');
      onClose();
      onMade(data.id, data.subject);
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.email.new')} closeLabel={t('shell.close')} data-testid="template-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void make();
          }}
        >
          {error && !error.fieldMessage('name') ? <Notice tone="danger" title={t('money.email.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.email.name')} htmlFor="template-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="template-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="template-name" />
          </FieldRow>
          <FieldRow label={t('money.email.subject')} htmlFor="template-subject" error={error?.fieldMessage('subject') ?? null}>
            <Input id="template-subject" value={subject} onChange={(e) => setSubject(e.target.value)} data-testid="template-subject" />
          </FieldRow>
          <FieldRow label={t('money.email.source.way')}>
            <div className="flex flex-wrap gap-1" role="group" aria-label={t('money.email.source.way')} data-testid="template-way">
              {(
                [
                  ['design', LayoutTemplate],
                  ['plain', Type],
                  ['code', Code],
                ] as const
              ).map(([value, icon]) => (
                <Button key={value} size="sm" variant={way === value ? 'secondary' : 'ghost'} aria-pressed={way === value} onClick={() => setWay(value)} data-testid={`template-way-${value}`}>
                  <Icon icon={icon} size="sm" />
                  {t(`money.email.source.way.${value}`)}
                </Button>
              ))}
            </div>
          </FieldRow>
          {way === 'design' ? (
            <FieldRow label={t('money.email.startFrom')} htmlFor="template-start">
              <TemplateField
                id="template-start"
                type="email"
                also={{ type: 'page-starter', category: 'email' }}
                value={start}
                onChange={setStart}
                clearable
                placeholder={t('money.email.blank')}
                testId="template-start"
              />
            </FieldRow>
          ) : null}
          <CreateFooter onCancel={onClose} action={t('money.email.create')} disabled={busy || !name.trim()} testId="template-create" />
        </form>
      </DialogContent>
    </Dialog>
  );
}
