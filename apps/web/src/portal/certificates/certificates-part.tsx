// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TemplateCard } from '@mados/shared/templates';
import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Award, Download, MoreHorizontal, Plus } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { TemplateField } from '../../shared/templates/template-picker.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MemberNameRows } from '../common.tsx';
import { base64ToBlob, errorOf, ReadState, saveBlob, useAct } from '../../money/common.tsx';
import { ContactsPicker } from '../contacts-picker.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';

interface Template {
  id: string;
  name: string;
  title: string;
  body: string;
  fallbacks: Record<string, string>;
  expiresDays: number | null;
  reminderDays: number | null;
  projectId: string | null;
}

interface Certificate {
  id: string;
  templateId: string;
  contactId: string;
  number: string;
  holderName: string;
  title: string;
  status: 'valid' | 'expired' | 'revoked';
  issuedAt: string;
  expiresAt: string | null;
}

const READS = ['memberships.certificates.templates.list', 'memberships.certificates.list'] as const;
const ALL = 'all';

export function CertificatesPart() {
  const { t, format } = useApp();
  const act = useAct();
  const api = useApi();
  const templates = useToolQuery('memberships.certificates.templates.list', {});
  const [templateId, setTemplateId] = useState(ALL);
  const issued = useToolQuery('memberships.certificates.list', templateId === ALL ? {} : { templateId });
  const [editing, setEditing] = useState<Template | 'new' | null>(null);
  const [issuing, setIssuing] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const pdf = async (c: Certificate) => {
    try {
      const file = await api.call('memberships.certificates.pdf', { id: c.id });
      saveBlob(base64ToBlob(file.pdfBase64, 'application/pdf'), file.fileName);
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  const exportCsv = async () => {
    const done = await act({
      tool: 'memberships.certificates.export',
      input: templateId === ALL ? {} : { templateId },
      done: (r) => t('portal.certificate.exported', { count: r.count }),
      refresh: [],
      undoable: false,
    });
    if (done) saveBlob(new Blob([done.csv], { type: 'text/csv' }), done.fileName);
  };
  return (
    <div className="flex flex-col gap-4" data-testid="certificates-part">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col">
          <h2 className="sr-only">{t('portal.part.certificates')}</h2>
        </div>
        <Button variant="primary" disabled={(templates.data?.templates.length ?? 0) === 0} onClick={() => setIssuing(true)} data-testid="certificate-issue">
          <Icon icon={Award} size="sm" />
          {t('portal.certificate.issue')}
        </Button>
      </div>
      {problem ? <Notice tone="danger" title={problem} /> : null}
      <Card
        title={t('portal.certificate.templates')}
        data-testid="certificate-templates"
        actions={
          <Button size="sm" onClick={() => setEditing('new')} data-testid="template-new">
            <Icon icon={Plus} size="sm" />
            {t('portal.certificate.newTemplate')}
          </Button>
        }
      >
        <ul className="flex flex-col">
          {(templates.data?.templates ?? []).map((tpl) => (
            <li key={tpl.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="template-row">
              <span className="min-w-0 flex-1 truncate text-body-medium text-text">{tpl.name}</span>
              {tpl.expiresDays ? <span className="text-small text-text-muted">{t('portal.certificate.lasts', { days: tpl.expiresDays })}</span> : null}
              <Button size="sm" variant="ghost" onClick={() => setEditing(tpl)}>
                {t('portal.edit')}
              </Button>
            </li>
          ))}
        </ul>
      </Card>
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('portal.filters')}>
        <Select value={templateId} onValueChange={setTemplateId}>
          <SelectTrigger className="w-56" aria-label={t('portal.certificate.template')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('portal.certificate.anyTemplate')}</SelectItem>
            {(templates.data?.templates ?? []).map((tpl) => (
              <SelectItem key={tpl.id} value={tpl.id}>
                {tpl.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button className="ms-auto" onClick={() => void exportCsv()} data-testid="certificate-export">
          <Icon icon={Download} size="sm" />
          {t('portal.certificate.export')}
        </Button>
      </div>
      <ReadState query={issued} empty={(d) => d.certificates.length === 0} icon={Award} emptyTitle={t('portal.certificate.noneIssued')} testId="certificates">
        {(d) => (
          <Table phone={[2, 5, 6]} data-testid="certificates-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.certificate.number')}</TableHead>
                <TableHead>{t('portal.certificate.holder')}</TableHead>
                <TableHead>{t('portal.certificate.title')}</TableHead>
                <TableHead>{t('portal.certificate.issued')}</TableHead>
                <TableHead>{t('portal.status')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              <MemberNameRows rows={d.certificates}>{(c, name) => (
                <TableRow key={c.id} data-testid="certificate-row">
                  <TableCell>
                    <Mono>{c.number}</Mono>
                  </TableCell>
                  <TableCell>
                    {name}
                  </TableCell>
                  <TableCell className="text-body text-text-secondary">{c.title}</TableCell>
                  <TableCell className="text-body text-text-secondary">{format.date(new Date(c.issuedAt))}</TableCell>
                  <TableCell>
                    <Badge tone={c.status === 'valid' ? 'success' : 'neutral'}>{t(`portal.certificate.${c.status}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('portal.certificate.actions', { number: c.number })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => void pdf(c)}>{t('portal.certificate.download')}</MenuItem>
                        {c.status !== 'revoked' ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.certificates.revoke', input: { id: c.id }, done: () => t('portal.certificate.revokedDone', { number: c.number }), refresh: READS })}>
                            {t('portal.certificate.revoke')}
                          </MenuItem>
                        ) : null}
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              )}</MemberNameRows>
            </TableBody>
          </Table>
        )}
      </ReadState>
      <TemplateDialog template={editing} onClose={() => setEditing(null)} />
      <IssueDialog open={issuing} templates={templates.data?.templates ?? []} cards={templates.data?.cards ?? []} onClose={() => setIssuing(false)} />
    </div>
  );
}

function TemplateDialog({ template, onClose }: { template: Template | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const existing = template !== null && template !== 'new' ? template : null;
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [title, setTitle] = useState('');
  const [body, setBody] = useState('');
  const [expires, setExpires] = useState('');
  const [reminder, setReminder] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = template === null ? null : (existing?.id ?? 'new');
  if (stamp !== seen) {
    setSeen(stamp);
    setName(existing?.name ?? '');
    setTitle(existing?.title ?? '');
    setBody(existing?.body ?? '');
    setExpires(existing?.expiresDays ? String(existing.expiresDays) : '');
    setReminder(existing?.reminderDays ? String(existing.reminderDays) : '');
    setError(null);
  }
  const days = (value: string) => (value.trim() ? Number.parseInt(value, 10) : null);
  const save = async () => {
    const done = await act({
      tool: 'memberships.certificates.templates.update',
      input: { ...(existing ? { id: existing.id } : {}), name: name.trim(), title: title.trim() || name.trim(), body, expiresDays: days(expires), reminderDays: days(expires) === null ? null : days(reminder) },
      done: (x) => t('portal.certificate.templateSaved', { name: x.name }),
      refresh: READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={template !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={existing ? t('portal.edit') : t('portal.certificate.newTemplate')} closeLabel={t('shell.close')} data-testid="template-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <FieldRow label={t('portal.certificate.templateName')} htmlFor="template-name">
            <Input id="template-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="template-name" />
          </FieldRow>
          <FieldRow label={t('portal.certificate.title')} htmlFor="template-title">
            <Input id="template-title" value={title} placeholder={name} onChange={(e) => setTitle(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('portal.certificate.text')} htmlFor="template-body">
            <Textarea id="template-body" value={body} placeholder={t('portal.certificate.textHint')} onChange={(e) => setBody(e.target.value)} data-testid="template-body" />
          </FieldRow>
          <FieldRow label={t('portal.certificate.expires')} htmlFor="template-expires">
            <div className="flex items-center gap-2">
              <Input id="template-expires" type="number" min={1} className="w-24" value={expires} placeholder={t('portal.certificate.never')} onChange={(e) => setExpires(e.target.value)} />
              <span className="text-body text-text-muted">{t('portal.plan.days')}</span>
            </div>
          </FieldRow>
          {expires.trim() ? (
            <FieldRow label={t('portal.certificate.reminder')} htmlFor="template-reminder">
              <div className="flex items-center gap-2">
                <Input id="template-reminder" type="number" min={1} className="w-24" value={reminder} onChange={(e) => setReminder(e.target.value)} />
                <span className="text-body text-text-muted">{t('portal.certificate.daysBefore')}</span>
              </div>
            </FieldRow>
          ) : null}
          <CreateFooter onCancel={onClose} action={t('portal.save')} disabled={!name.trim()} testId="template-save" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

const NONE = 'none';

function IssueDialog({ open, templates, cards, onClose }: { open: boolean; templates: readonly Template[]; cards: readonly TemplateCard[]; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const courses = useToolQuery('memberships.courses.list', open ? {} : null);
  const [seen, setSeen] = useState(false);
  const [templateId, setTemplateId] = useState('');
  const [courseId, setCourseId] = useState(NONE);
  const [contactIds, setContactIds] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setTemplateId(templates[0]?.id ?? '');
      setCourseId(NONE);
      setContactIds([]);
      setError(null);
    }
  }
  const save = async () => {
    const done = await act({
      tool: 'memberships.certificates.issue',
      input: { templateId, contactIds, ...(courseId === NONE ? {} : { courseId }) },
      done: (r) => t('portal.certificate.issued', { count: r.certificates.length }),
      refresh: READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.certificate.issue')} closeLabel={t('shell.close')} data-testid="issue-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <FieldRow label={t('portal.certificate.template')} htmlFor="issue-template">
          <TemplateField id="issue-template" type="certificate" value={cards.find((c) => c.id === templateId) ?? null} onChange={(card) => setTemplateId(card?.id ?? '')} testId="issue-template" />
        </FieldRow>
        <FieldRow label={t('portal.certificate.course')}>
          <Select value={courseId} onValueChange={setCourseId}>
            <SelectTrigger className="w-full" aria-label={t('portal.certificate.course')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('portal.certificate.noCourse')}</SelectItem>
              {(courses.data?.courses ?? []).map((c) => (
                <SelectItem key={c.id} value={c.id}>
                  {c.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        <FieldRow label={t('portal.part.members')}>
          <ContactsPicker value={contactIds} onChange={setContactIds} label={t('portal.contacts.add')} id="issue-contacts" />
        </FieldRow>
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" disabled={!templateId || contactIds.length === 0} onClick={() => void save()} data-testid="issue-save">
            {t('portal.certificate.issue')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
