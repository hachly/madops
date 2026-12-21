// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { Download } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { matchingIds } from '../records/list/bulk-actions.tsx';
import { isLinkedKey } from '../records/list/linked-fields.ts';
import type { BulkContext } from '../records/list/record-list.tsx';
import type { RecordKindConfig } from '../records/types.ts';
import { useToast } from '../shell/toasts.tsx';

interface ExportJob {
  id: string;
  status: 'queued' | 'running' | 'finished';
  count: number;
  fileId: string | null;
}

const POLL_MS = 800;

export interface ExportButtonProps {
  kind: RecordKindConfig;
  bulk: BulkContext;
  lead: readonly string[];
  allowed: (key: string) => boolean;
}

export function ExportButton({ kind, bulk, lead, allowed }: ExportButtonProps) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const tools = kind.tools.export;
  if (!tools) return null;

  const run = async () => {
    const chosen = bulk.selection();
    if (!chosen) return;
    setBusy(true);
    try {
      const selection = 'matching' in chosen ? { ids: await matchingIds(api, kind, chosen) } : chosen;
      const columns = [...new Set([...lead, ...bulk.columns.filter((key) => allowed(key) && (!isLinkedKey(key) || (tools.linked !== undefined && key.startsWith(tools.linked))))])];
      let job = await api.callNamed<ExportJob>(tools.start, { selection, columns });
      while (job.status !== 'finished') {
        await new Promise((resolve) => setTimeout(resolve, POLL_MS));
        job = await api.callNamed<ExportJob>(tools.get, { id: job.id });
      }
      if (!job.fileId) {
        toast({ message: t('crm.export.empty') });
        return;
      }
      const link = await api.call('records.files.link', { fileId: job.fileId });
      toast({ message: t('crm.export.done', { count: format.number(job.count) }) });
      window.location.assign(link.url);
    } catch (error) {
      toast({ message: (error as Error).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };

  return (
    <Button variant="ghost" size="sm" disabled={busy} onClick={() => void run()} data-testid="bulk-export">
      <Icon icon={Download} size="sm" />
      {busy ? t('crm.export.running') : t('crm.export.button')}
    </Button>
  );
}
