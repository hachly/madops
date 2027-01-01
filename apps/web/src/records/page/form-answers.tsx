// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Notice, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { IfMay } from '../../shared/may.tsx';
import { answerText } from '../answer-text.ts';
import { FileLink } from '../field-files.tsx';

export function answers(entry: { type: string; id: string }): string | null {
  const [type, , submissionId] = entry.id.split(':');
  return entry.type === 'form' && type === 'form' && submissionId ? submissionId : null;
}

export const signedDocument = (entry: { type: string; id: string }): string | null => (entry.type === 'document' && entry.id.startsWith('signed:') ? (entry.id.split(':')[1] ?? null) : null);

export function FormAnswers({ contactId, submissionId, onClose }: { contactId: string; submissionId: string | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const read = useToolQuery('sites.submissions.of-contact', submissionId ? { contactId, id: submissionId } : null);
  const one = read.data?.submissions[0];
  return (
    <Sheet open={submissionId !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <SheetContent title={one?.form ?? t('records.formAnswers.title')} description={one ? format.dateTime(new Date(one.at)) : ''} closeLabel={t('shell.close')} className="overflow-y-auto" data-testid="form-answers">
        {read.loading ? <Skeleton className="h-32 w-full" /> : null}
        {read.error ? <Notice tone="danger" title={read.error.message} /> : null}
        {read.data && !one ? <Notice tone="info" title={t('records.formAnswers.gone')} /> : null}
        {one ? (
          <div className="flex flex-col items-start gap-4">
            {one.status === 'unpaid' ? <Badge tone="warning">{t('money.status.unpaid')}</Badge> : null}
            <dl className="flex w-full flex-col gap-3">
              {one.answers.map((a) => (
                <div key={a.question} className="flex flex-col gap-0.5">
                  <dt className="text-small text-text-muted">{a.question}</dt>
                  <dd className="break-words whitespace-pre-wrap text-body text-text">
                    {a.files.length ? (
                      <span className="flex flex-col items-start gap-1">
                        {a.files.map((file) => (
                          <FileLink key={file.id} id={file.id} name={file.name} />
                        ))}
                      </span>
                    ) : (
                      answerText(a.value, a.type, t, format)
                    )}
                  </dd>
                </div>
              ))}
            </dl>
            {one.projectId && one.status !== 'unpaid' ? (
              <IfMay tool="sites.submissions.get">
                <Button asChild>
                  <Link to="/s/$subAccountId/sites/$projectId" params={{ subAccountId: api.subAccountId, projectId: one.projectId }} search={{ view: 'submissions', type: 'form', submission: one.id }} data-testid="form-answers-form">
                    {t('records.formAnswers.open')}
                  </Link>
                </Button>
              </IfMay>
            ) : null}
          </div>
        ) : null}
      </SheetContent>
    </Sheet>
  );
}
