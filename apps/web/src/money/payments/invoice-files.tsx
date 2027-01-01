// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FileDrop, Icon, Notice } from '@mados/ui';
import { Paperclip, X } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { errorOf, useAct } from '../common.tsx';
import { PAYMENT_READS } from './types.ts';
import { base64Of } from '../../shared/base64.ts';

type Invoice = ToolOutput<'payments.invoices.pdf'>['invoice'];

const MOST = 10;
const MOST_BYTES = 10 * 1024 * 1024;

export function InvoiceAttachments({ invoice, disabled }: { invoice: Invoice | null; disabled: boolean }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const files = invoice?.attachments ?? [];
  const add = async (chosen: File[]) => {
    if (!invoice) return;
    setProblem(null);
    const file = chosen[0];
    if (!file) return;
    if (file.size > MOST_BYTES) {
      setProblem(t('money.invoice.fileTooBig', { name: file.name }));
      return;
    }
    setBusy(true);
    await act({
      tool: 'payments.invoices.attachments.add',
      input: { id: invoice.id, name: file.name, contentType: file.type || 'application/octet-stream', contentBase64: await base64Of(file) },
      done: () => t('money.invoice.fileAdded', { name: file.name }),
      refresh: PAYMENT_READS,
      onError: (caught) => {
        setProblem(caught.message);
        return true;
      },
    });
    setBusy(false);
  };
  const remove = (fileId: string, name: string) =>
    void act({ tool: 'payments.invoices.attachments.remove', input: { id: invoice?.id ?? '', fileId }, done: () => t('money.invoice.fileRemoved', { name }), refresh: PAYMENT_READS });
  const open = async (fileId: string) => {
    try {
      const link = await api.call('records.files.link', { fileId });
      window.open(link.url, '_blank', 'noopener');
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  return (
    <div className="flex flex-col gap-2" data-testid="invoice-attachments">
      <span className="flex items-center gap-2 text-body-medium text-text">
        <Icon icon={Paperclip} size="sm" />
        {t('money.invoice.attachments')}
      </span>
      {invoice === null ? <p className="ps-6 text-small text-text-muted">{t('money.invoice.attachAfterSave')}</p> : null}
      {files.length > 0 ? (
        <ul className="flex flex-col gap-1 ps-6">
          {files.map((f) => (
            <li key={f.fileId} className="flex items-center justify-between gap-2 rounded-md border border-border px-3 py-1.5" data-testid="invoice-attachment">
              <button type="button" className="min-w-0 truncate text-start text-body text-text-accent hover:underline" onClick={() => void open(f.fileId)}>
                {f.name}
              </button>
              <span className="flex shrink-0 items-center gap-2">
                <span className="text-small text-text-muted">{t('money.invoice.fileSize', { size: format.number(Math.max(1, Math.round(f.size / 1024))) })}</span>
                <Button size="icon-sm" variant="ghost" aria-label={t('money.invoice.removeFile', { name: f.name })} disabled={disabled} onClick={() => remove(f.fileId, f.name)}>
                  <Icon icon={X} size="sm" />
                </Button>
              </span>
            </li>
          ))}
        </ul>
      ) : null}
      {invoice !== null && !disabled && files.length < MOST ? (
        <FileDrop className="ms-6" disabled={busy} onFiles={(chosen) => void add(chosen)} text={{ choose: t('money.invoice.addFile'), hint: t('money.invoice.addFileHint') }} />
      ) : null}
      {problem ? <Notice tone="danger" className="ms-6" title={t('money.invoice.fileRefused')} description={problem} /> : null}
    </div>
  );
}
