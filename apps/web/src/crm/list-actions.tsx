// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Menu, MenuContent, MenuItem, MenuTrigger } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { CopyCheck, GitMerge, MoreHorizontal, Plus, Settings2, Trash2, Upload } from 'lucide-react';
import { lazy, Suspense, useState } from 'react';
import { useApp } from '../app-context.tsx';
import { deferred } from '../routes/deferred.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { kindWord } from '../records/kinds.ts';
import { BulkButton } from '../records/list/bulk-bar.tsx';
import type { BulkContext } from '../records/list/record-list.tsx';
import type { RecordKindConfig } from '../records/types.ts';
import { AddRecordDialog } from './add-record.tsx';
import { AddToPipelineButton } from './add-to-pipeline.tsx';
import { MergeDialog } from './merge-dialog.tsx';
import { MERGE_MANY_MOST, MergeManyDialog } from './merge-many-dialog.tsx';
import { ExportButton } from './export.tsx';
import type { ImportConfig } from './import-dialog.tsx';

const form = deferred(async () => ({ default: (await import('./import-dialog.tsx')).ImportDialog }));
const ImportForm = lazy(form.read);

export function ImportDialog(props: { config: ImportConfig; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  if (!props.open && !form.current()) return null;
  const pending = (
    <Dialog open={props.open} onOpenChange={(next) => (next ? undefined : props.onClose())}>
      <DialogContent title={props.config.title} closeLabel={t('shell.close')} className="max-w-3xl" aria-busy />
    </Dialog>
  );
  return (
    <Suspense fallback={pending}>
      <ImportForm {...props} />
    </Suspense>
  );
}

export interface ListActionsProps {
  kind: RecordKindConfig;
  subAccountId: string;
  importConfig?: ImportConfig;
  duplicatesPath?: 'contacts/duplicates' | 'companies/duplicates';
  object?: string;
  allCustom?: boolean;
}

export function ListActions({ kind, subAccountId, importConfig, duplicatesPath, object, allCustom }: ListActionsProps) {
  const { t } = useApp();
  const navigate = useNavigate();
  const { may, probe } = useMay([
    ...(kind.tools.create ? [kind.tools.create] : []),
    ...(importConfig ? [importConfig.tools.start] : []),
    ...(kind.tools.duplicates ? [kind.tools.duplicates.list] : []),
    ...(kind.tools.restore ? [kind.tools.restore] : []),
    ...(kind.kind === 'contact' ? ['contacts.settings.update'] : []),
  ], { failedIsNone: true });
  const canCreate = kind.tools.create && mayShow(may, kind.tools.create);
  const canImport = importConfig && mayShow(may, importConfig.tools.start);
  const duplicates = duplicatesPath && kind.tools.duplicates && mayShow(may, kind.tools.duplicates.list);
  const canRestore = kind.tools.restore && mayShow(may, kind.tools.restore);
  const canConfigure = kind.kind === 'contact' && mayShow(may, 'contacts.settings.update');
  const openTrash = () =>
    void (object === undefined
      ? navigate({ to: kind.kind === 'company' ? '/s/$subAccountId/companies/trash' : '/s/$subAccountId/contacts/trash', params: { subAccountId } })
      : navigate({ to: '/s/$subAccountId/objects/trash', params: { subAccountId }, search: { object } }));
  const [adding, setAdding] = useState(false);
  const [importing, setImporting] = useState<boolean | null>(null);
  return (
    <>
      {probe}
      {canImport ? (
        <Button variant="secondary" onFocus={form.prepare} onPointerEnter={form.prepare} onClick={() => setImporting(true)} data-testid="import-button">
          <Icon icon={Upload} size="sm" />
          {t('crm.import.button')}
        </Button>
      ) : null}
      {duplicates || canRestore || canConfigure ? (
        <Menu>
          <MenuTrigger asChild>
            <Button variant="ghost" size="icon" aria-label={t('crm.list.more')} data-testid="list-more">
              <Icon icon={MoreHorizontal} />
            </Button>
          </MenuTrigger>
          <MenuContent>
            {duplicates ? (
              <MenuItem onSelect={() => void navigate({ to: duplicatesPath === 'contacts/duplicates' ? '/s/$subAccountId/contacts/duplicates' : '/s/$subAccountId/companies/duplicates', params: { subAccountId } })} data-testid="open-duplicates">
                <Icon icon={CopyCheck} size="sm" />
                {t('crm.duplicates.open')}
              </MenuItem>
            ) : null}
            {canRestore ? (
              <MenuItem onSelect={openTrash} data-testid="open-trash">
                <Icon icon={Trash2} size="sm" />
                {t('crm.trash.open')}
              </MenuItem>
            ) : null}
            {canConfigure ? (
              <MenuItem onSelect={() => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: 'contacts' } })} data-testid="open-contact-settings">
                <Icon icon={Settings2} size="sm" />
                {t('crm.list.contactSettings')}
              </MenuItem>
            ) : null}
          </MenuContent>
        </Menu>
      ) : null}
      {canCreate ? (
        <Button variant="primary" onClick={() => setAdding(true)} data-testid="add-record-button">
          <Icon icon={Plus} size="sm" />
          {t('crm.add.button', { record: kindWord(t, kind, 'one') })}
        </Button>
      ) : null}
      {canCreate ? <AddRecordDialog kind={kind} subAccountId={subAccountId} open={adding} onClose={() => setAdding(false)} {...(allCustom ? { allCustom } : {})} /> : null}
      {canImport && importing !== null ? <ImportDialog config={importConfig} open={importing} onClose={() => setImporting(false)} /> : null}
    </>
  );
}

export function ListBulkActions({ kind, subAccountId, bulk, lead, allowed }: { kind: RecordKindConfig; subAccountId: string; bulk: BulkContext; lead: readonly string[]; allowed: (key: string) => boolean }) {
  const { t } = useApp();
  const [merging, setMerging] = useState<[string, string] | null>(null);
  const [mergingMany, setMergingMany] = useState<string[] | null>(null);
  const [a, b] = bulk.ids;
  const merge = kind.tools.duplicates;
  const { may, probe } = useMay([
    ...(merge ? [merge.preview, merge.apply, ...(merge.many ? [merge.many] : [])] : []),
    ...(kind.tools.export ? [kind.tools.export.start] : []),
    ...(kind.kind === 'contact' ? ['opportunities.create'] : []),
  ], { failedIsNone: true });
  const canMerge = merge && mayShow(may, merge.preview) && mayShow(may, merge.apply);
  const canMergeMany = Boolean(canMerge && merge?.many && mayShow(may, merge.many));
  return (
    <>
      {probe}
      {kind.tools.export && mayShow(may, kind.tools.export.start) ? <ExportButton kind={kind} bulk={bulk} lead={lead} allowed={allowed} /> : null}
      {kind.kind === 'contact' && mayShow(may, 'opportunities.create') ? <AddToPipelineButton bulk={bulk} subAccountId={subAccountId} /> : null}
      {canMerge && bulk.ids.length === 2 && a && b ? (
        <BulkButton id="bulk-merge" icon={GitMerge} label={t('crm.merge.button')} onSelect={() => setMerging([a, b])} />
      ) : null}
      {canMergeMany && bulk.ids.length > 2 && bulk.ids.length === bulk.count && bulk.ids.length <= MERGE_MANY_MOST ? (
        <BulkButton id="bulk-merge-many" icon={GitMerge} label={t('crm.merge.button')} onSelect={() => setMergingMany([...bulk.ids])} />
      ) : null}
      <MergeDialog
        kind={kind}
        subAccountId={subAccountId}
        ids={canMerge ? merging : null}
        onClose={(merged) => {
          setMerging(null);
          if (merged) bulk.clear();
        }}
      />
      <MergeManyDialog
        kind={kind}
        subAccountId={subAccountId}
        ids={canMergeMany ? mergingMany : null}
        onClose={(merged) => {
          setMergingMany(null);
          if (merged) bulk.clear();
        }}
      />
    </>
  );
}
