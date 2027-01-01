// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Download, FileDown, Inbox, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { base64ToBlob, ContactLabel, ContactName, errorOf, saveBlob, useAct } from '../../money/common.tsx';
import { answerText, filesOf } from '../../records/answer-text.ts';
import { FileLink } from '../../records/field-files.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { useToast } from '../../shell/toasts.tsx';
import type { Form, FormField, Submission } from './types.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { usePagedList } from '../../shared/pages.tsx';

const ALL = 'all';
type View = typeof ALL | Submission['status'] | 'trash';

export function Submissions({ form, open }: { form: Form; open?: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const [view, setView] = useState<View>(ALL);
  const [opened, setOpened] = useState<Submission | null>(null);
  useEffect(() => {
    if (!open) return;
    let live = true;
    api.call('sites.submissions.get', { id: open }).then(
      (fresh) => {
        if (live && fresh.formId === form.id) setOpened(fresh);
      },
      () => {
      },
    );
    return () => {
      live = false;
    };
  }, [api, open, form.id]);
  const [exporting, setExporting] = useState(false);
  const list = usePagedList('sites.submissions.list', {
    formId: form.id,
    limit: 100,
    ...(view === 'trash' ? { trash: true } : view === ALL ? {} : { status: view }),
  });
  const contacts = useContactPage((list.data?.submissions ?? []).flatMap(s => s.contactId ? [s.contactId] : []));
  const closed = list.data ? list.data.answersClosed !== null : false;
  const first = form.fields.find((f) => f.type === 'email') ?? form.fields[0];

  const exportAll = async () => {
    setExporting(true);
    try {
      const { data } = await api.change('sites.submissions.export', { formId: form.id });
      window.open(data.url, '_blank', 'noopener');
      toast({ message: t('sites.submissions.exported', { count: format.number(data.rows) }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setExporting(false);
    }
  };

  return (
    <section className="flex flex-col gap-3" data-testid="form-submissions" aria-labelledby="form-submissions-title">
      <div className="flex flex-wrap items-end justify-between gap-2">
        <div className="flex flex-col gap-0.5">
          <h2 id="form-submissions-title" className="text-title-sm text-text">
            {t('sites.submissions.title')}
          </h2>
          {list.data && list.data.counts.finished + list.data.counts.partial + list.data.counts.spam > 0 ? (
            <p className="text-body text-text-muted">
              {t('sites.submissions.counts', { finished: format.number(list.data.counts.finished), partial: format.number(list.data.counts.partial), spam: format.number(list.data.counts.spam) })}
            </p>
          ) : null}
        </div>
        <div className="flex items-center gap-2">
          <Select value={view} onValueChange={(value) => setView(value as View)}>
            <SelectTrigger className="w-36" aria-label={t('sites.submissions.show')} data-testid="submissions-view">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('sites.submissions.all')}</SelectItem>
              {(['finished', 'partial', 'spam'] as const).map((status) => (
                <SelectItem key={status} value={status}>
                  {t(`sites.submissionStatus.${status}` as MessageKey)}
                </SelectItem>
              ))}
              <SelectItem value="trash">{t('sites.list.trash')}</SelectItem>
            </SelectContent>
          </Select>
          {closed ? null : (
            <Button disabled={exporting} onClick={() => void exportAll()} data-testid="submissions-export">
              <Icon icon={Download} size="sm" />
              {t('sites.submissions.export')}
            </Button>
          )}
        </div>
      </div>
      {list.error && !list.data ? <ReadNotice title={t('sites.list.readError')} error={list.error} /> : null}
      {list.loading ? <Skeleton className="h-row w-full" /> : null}
      {list.data && list.data.submissions.length === 0 ? <EmptyState icon={Inbox} title={view === 'trash' ? t('sites.submissions.trashEmpty') : t('sites.submissions.none')} /> : null}
      {closed ? (
        <p className="text-body text-text-muted" data-testid="submissions-closed">
          {t('sites.submissions.closed')}
        </p>
      ) : null}
      {list.data && list.data.submissions.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('sites.submissions.title')}>
            <TableHeader>
              <tr>
                <TableHead>{t('sites.submissions.when')}</TableHead>
                {closed ? (
                  <TableHead>{t('sites.submissions.page')}</TableHead>
                ) : (
                  <>
                    <TableHead>{first ? first.label : t('sites.submissions.answer')}</TableHead>
                    <TableHead className="hidden md:table-cell">{t('sites.submissions.contact')}</TableHead>
                  </>
                )}
                <TableHead className="w-px whitespace-nowrap">{t('sites.list.status')}</TableHead>
                {closed ? null : (
                  <TableHead>
                    <span className="sr-only">{t('sites.list.actions')}</span>
                  </TableHead>
                )}
              </tr>
            </TableHeader>
            <TableBody>
              {list.data.submissions.map((s) => (
                <TableRow key={s.id} data-testid="submission-row">
                  <TableCell className="whitespace-nowrap">
                    {closed ? (
                      <Mono className="text-mono-meta">{format.dateTime(new Date(s.at))}</Mono>
                    ) : (
                      <button type="button" className="hover:underline" onClick={() => setOpened(s)} data-testid="submission-open">
                        <Mono className="text-mono-meta">{format.dateTime(new Date(s.at))}</Mono>
                      </button>
                    )}
                  </TableCell>
                  {closed ? (
                    <TableCell className="w-full max-w-0">
                      <Mono className="block whitespace-normal break-all text-mono-meta">{s.pageUrl?.replace(/^https?:\/\//, '') ?? '—'}</Mono>
                    </TableCell>
                  ) : (
                    <>
                      <TableCell className="max-w-0">
                        <span className="block truncate"><bdi>{first && s.answers[first.key] !== undefined ? answerText(s.answers[first.key], first.type, t, format) : '—'}</bdi></span>
                      </TableCell>
                      <TableCell className="hidden md:table-cell">
                        <ContactLabel id={s.contactId} row={s.contactId ? contacts.rows.get(s.contactId) : undefined} loading={contacts.loading} />
                      </TableCell>
                    </>
                  )}
                  <TableCell className="w-px whitespace-nowrap">
                    <Badge tone={s.status === 'finished' ? 'success' : s.status === 'spam' ? 'danger' : 'neutral'}>{t(`sites.submissionStatus.${s.status}` as MessageKey)}</Badge>
                  </TableCell>
                  {closed ? null : (
                    <TableCell className="w-10">
                      {view !== 'trash' ? (
                        <Button
                          size="icon-sm"
                          variant="ghost"
                          aria-label={t('sites.submissions.delete')}
                          onClick={() => void act({ tool: 'sites.submissions.delete', input: { id: s.id }, done: () => t('sites.submissions.deleted'), refresh: ['sites.submissions.list'] })}
                          data-testid="submission-delete"
                        >
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      ) : null}
                    </TableCell>
                  )}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      {list.pager}
      <Sheet open={opened !== null} onOpenChange={(next) => (next ? null : setOpened(null))}>
        <SheetContent title={t('sites.submissions.one')} description={opened ? format.dateTime(new Date(opened.at)) : ''} closeLabel={t('shell.close')} className="overflow-y-auto" data-testid="submission-sheet">
          {opened ? <SubmissionDetail submission={opened} fields={form.fields} /> : null}
        </SheetContent>
      </Sheet>
    </section>
  );
}

function SubmissionDetail({ submission, fields }: { submission: Submission; fields: readonly FormField[] }) {
  const { t, format } = useApp();
  const asked = new Map(fields.map((f) => [f.key, f]));
  const answered = [...new Set([...asked.keys(), ...Object.keys(submission.answers)])].filter((key) => submission.answers[key] !== undefined);
  const api = useApi();
  const toast = useToast();
  const pdf = async () => {
    try {
      const out = await api.call('sites.submissions.get', { id: submission.id, pdf: true });
      if (out.pdfBase64) saveBlob(base64ToBlob(out.pdfBase64, 'application/pdf'), `submission-${submission.id}.pdf`);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return (
    <div className="flex flex-col gap-4">
      <dl className="flex flex-col gap-3">
        {answered.map((key) => [key, submission.answers[key]] as const).map(([key, value]) => (
          <div key={key} className="flex flex-col gap-0.5">
            <dt className="text-small text-text-muted">{asked.get(key)?.label ?? key}</dt>
            <dd className="break-words text-body text-text">
              {filesOf(value).length > 0 ? (
                <ul className="flex flex-col items-start gap-1">
                  {filesOf(value).map((file) => (
                    <li key={file.id} className="max-w-full">
                      <FileLink id={file.id} name={file.name} />
                    </li>
                  ))}
                </ul>
              ) : (
                <bdi>{answerText(value, asked.get(key)?.type, t, format)}</bdi>
              )}
            </dd>
          </div>
        ))}
      </dl>
      {submission.unused.length > 0 ? (
        <Notice
          tone="warning"
          title={t('sites.submissions.unused')}
          description={submission.unused.map((u) => (
            <span key={`${u.key}-${u.reason}`} className="block">
              {u.key ? `${asked.get(u.key)?.label ?? u.key}: ${u.reason}` : u.reason}
            </span>
          ))}
          data-testid="submission-unused"
        />
      ) : null}
      <dl className="flex flex-col gap-2 border-t border-border pt-3 text-small">
        <div className="flex justify-between gap-2">
          <dt className="text-text-muted">{t('sites.submissions.contact')}</dt>
          <dd>
            <ContactName id={submission.contactId} />
          </dd>
        </div>
        {submission.pageUrl ? (
          <div className="flex flex-col gap-0.5">
            <dt className="text-text-muted">{t('sites.submissions.page')}</dt>
            <dd>
              <Mono className="break-all text-mono-meta">{submission.pageUrl}</Mono>
            </dd>
          </div>
        ) : null}
        {submission.source.referrer ? (
          <div className="flex flex-col gap-0.5">
            <dt className="text-text-muted">{t('sites.submissions.referrer')}</dt>
            <dd>
              <Mono className="break-all text-mono-meta">{submission.source.referrer}</Mono>
            </dd>
          </div>
        ) : null}
      </dl>
      <Button onClick={() => void pdf()} data-testid="submission-pdf">
        <Icon icon={FileDown} size="sm" />
        {t('sites.submissions.pdf')}
      </Button>
    </div>
  );
}
