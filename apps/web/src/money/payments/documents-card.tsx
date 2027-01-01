// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Skeleton } from '@mados/ui';
import { FileSignature, Plus } from 'lucide-react';
import { Suspense, lazy, useState } from 'react';
import { useAllowed } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { TONE } from './types.ts';
import { usePagedList } from '../../shared/pages.tsx';

const DocumentDetail = lazy(async () => ({ default: (await import('./document-detail.tsx')).DocumentDetail }));
const DocumentDialog = lazy(async () => ({ default: (await import('./documents.tsx')).DocumentDialog }));

export function DocumentsCard({ contactId, recordId }: { contactId: string | null; recordId?: string }) {
  const { t, format } = useApp();
  const { allowed } = useAllowed(['payments.documents.create', 'payments.documents.send']);
  const canSend = allowed?.has('payments.documents.create') && allowed.has('payments.documents.send');
  const list = usePagedList('payments.documents.list', recordId ? { recordId, limit: 10 } : contactId ? { contactId, limit: 10 } : null);
  const [sending, setSending] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const docs = list.data?.documents ?? [];
  if (list.error) return null;
  return (
    <Card
      title={t('money.command.documents')}
      data-testid="documents-card"
      actions={canSend ? (
        <Button variant="ghost" size="icon-sm" aria-label={t('money.docDetail.sendDocument')} title={t('money.docDetail.sendDocument')} onClick={() => setSending(true)} data-testid="documents-card-send">
          <Icon icon={Plus} size="sm" />
        </Button>
      ) : null}
    >
      {list.loading ? (
        <div className="p-3">
          <Skeleton className="w-1/2" />
        </div>
      ) : docs.length === 0 ? (
        <div className="flex flex-col items-start gap-2 p-3">
          <p className="text-small text-text-secondary">{t('money.docDetail.noneHere')}</p>
          {canSend ? (
            <Button size="sm" onClick={() => setSending(true)}>
              <Icon icon={FileSignature} size="sm" />
              {t('money.docDetail.sendDocument')}
            </Button>
          ) : null}
        </div>
      ) : (
        <ul className="flex flex-col p-1">
          {docs.map((d) => (
            <li key={d.id}>
              <button type="button" className="flex w-full items-center justify-between gap-2 rounded-sm px-2 py-1.5 text-start hover:bg-hover" onClick={() => setOpen(d.id)} data-testid="record-document">
                <span className="flex min-w-0 flex-col">
                  <span className="truncate text-body">{d.title}</span>
                  {d.recipients.map((r) =>
                    r.status === 'signed' && r.signedAt ? (
                      <span key={r.contactId} className="text-small text-text-muted">
                        {t(r.role === 'approver' ? 'money.docDetail.approvedBy' : 'money.docDetail.signedBy', { name: r.name ?? '', when: format.dateTime(new Date(r.signedAt)) })}
                        {r.signedAs ? ` ${t('money.docDetail.signedUnder', { name: r.signedAs })}` : null}
                      </span>
                    ) : null,
                  )}
                </span>
                <Badge tone={TONE[d.status] ?? 'neutral'}>{t(`money.document.status.${d.status}` as MessageKey)}</Badge>
              </button>
            </li>
          ))}
        </ul>
      )}
      {list.pager}
      <Suspense fallback={null}>
        {canSend && sending ? <DocumentDialog open onClose={() => setSending(false)} templateId={null} contactId={contactId} {...(recordId ? { recordId } : {})} /> : null}
        <DocumentDetail id={open} onClose={() => setOpen(null)} />
      </Suspense>
    </Card>
  );
}
