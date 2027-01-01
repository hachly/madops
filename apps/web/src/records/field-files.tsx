// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger } from '@mados/ui';
import { FileUp, Paperclip, Pencil, X } from 'lucide-react';
import { useRef, type ComponentProps } from 'react';
import { useApi, useToolQuery, type Api } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useFileLink } from '../shared/contact-avatar.tsx';
import { useToast } from '../shell/toasts.tsx';
import type { RecordFile, RecordRow } from './types.ts';
import { base64Of } from '../shared/base64.ts';

export async function uploadOf(recordId: string, file: File, place: { fieldId?: string; folderId?: string } = {}): Promise<ToolInput<'records.files.upload'>> {
  return { recordId, name: file.name, contentType: file.type || 'application/octet-stream', contentBase64: await base64Of(file), ...place };
}

export class PickedFile {
  readonly id: string;
  readonly name: string;
  constructor(file: { id: string; name: string }) {
    this.id = file.id;
    this.name = file.name;
  }
}

const NONE: readonly RecordFile[] = [];

export function useContactFiles(row: RecordRow | null): readonly RecordFile[] {
  const own = typeof row?.['contactId'] === 'string' ? row['contactId'] : null;
  const links = useToolQuery('records.links.list', row !== null && own === null ? { recordId: row.id } : null);
  const linked = (links.data?.links ?? []).filter((link) => link.other.kind === 'contact');
  const contactId = own ?? (linked.find((link) => link.primary) ?? linked[0])?.other.id ?? null;
  const files = useToolQuery('records.files.list', contactId !== null ? { recordId: contactId } : null);
  return files.data?.files.filter((file) => file.erased !== true).reverse() ?? NONE;
}

function FilePreview({ file }: { file: RecordFile }) {
  const link = useFileLink(/^image\/(png|jpeg|gif|webp|avif)$/.test(file.contentType) ? file.id : null);
  return link === null ? <Icon icon={Paperclip} size="sm" className="shrink-0 text-text-muted" /> : <img src={link} alt="" className="size-8 shrink-0 rounded-sm bg-chip object-cover" />;
}

export function FileSource({ files, onUpload, onPick, ...button }: { files: readonly RecordFile[]; onUpload: () => void; onPick: (file: RecordFile) => void } & Omit<ComponentProps<typeof Button>, 'onClick'>) {
  const { t } = useApp();
  if (files.length === 0) return <Button {...button} onClick={onUpload} />;
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button {...button} />
      </MenuTrigger>
      <MenuContent className="max-h-80 w-72 max-w-(--radix-dropdown-menu-content-available-width) overflow-y-auto" data-testid="file-source">
        <MenuItem onSelect={onUpload}>
          <Icon icon={FileUp} size="sm" className="shrink-0" />
          {t('records.files.uploadNew')}
        </MenuItem>
        <MenuSeparator />
        <MenuLabel>{t('records.files.onContact')}</MenuLabel>
        {files.map((file) => (
          <MenuItem key={file.id} onSelect={() => onPick(file)} data-testid="file-source-file">
            <FilePreview file={file} />
            <span className="min-w-0 truncate">{file.name}</span>
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

export async function openRecordFile(api: Api, fileId: string): Promise<void> {
  const link = await api.call('records.files.link', { fileId });
  window.open(link.url, '_blank', 'noopener');
}

export function FileLink({ id, name }: { id: string | null; name: string }) {
  const api = useApi();
  const toast = useToast();
  const shown = (
    <>
      <Icon icon={Paperclip} size="sm" className="shrink-0 text-text-muted" />
      <span className="truncate">{name}</span>
    </>
  );
  return id === null ? (
    <span className="inline-flex min-w-0 items-center gap-1.5 text-body text-text">{shown}</span>
  ) : (
    <button type="button" className="inline-flex min-w-0 max-w-full items-center gap-1.5 text-start text-body text-text-accent hover:underline" onClick={() => void openRecordFile(api, id).catch((error: Error) => toast({ message: error.message, tone: 'danger' }))}>
      {shown}
    </button>
  );
}

export function FileValue({ file, recordId, full }: { file: unknown; recordId: string; full: boolean }) {
  const { t } = useApp();
  const id = typeof file === 'string' ? file : null;
  const files = useToolQuery('records.files.list', full && id !== null ? { recordId } : null);
  const held = files.data?.files.find((f) => f.id === id);
  const erased = held?.erased === true;
  const name = file instanceof File || file instanceof PickedFile ? file.name : erased ? t('records.files.erased') : (held?.name ?? t('records.value.file'));
  return <FileLink id={full && !erased ? id : null} name={name} />;
}

export function FileEditor({ id, label, value, row, form, ofContact, invalid, clearable, className, onSave }: { id: string; label: string; value: unknown; row: RecordRow; form: boolean; ofContact: boolean; invalid: boolean; clearable: boolean; className: string; onSave: (value: File | PickedFile | null) => void }) {
  const { t } = useApp();
  const input = useRef<HTMLInputElement>(null);
  const files = useContactFiles(form || ofContact ? null : row);
  const held = value instanceof File || value instanceof PickedFile || (typeof value === 'string' && value !== '');
  return (
    <div className={cn('flex min-h-control min-w-0 items-center gap-2', className)}>
      <input
        ref={input}
        type="file"
        className="sr-only"
        tabIndex={-1}
        aria-hidden
        onChange={(event) => {
          const file = event.target.files?.[0];
          event.target.value = '';
          if (file) onSave(file);
        }}
      />
      {held ? <FileValue file={value} recordId={row.id} full /> : null}
      <FileSource files={files} onPick={(file) => onSave(new PickedFile(file))} id={id} type="button" size={held ? 'icon-sm' : 'sm'} variant={held ? 'ghost' : 'secondary'} aria-label={t(held ? 'records.field.replaceFileOf' : 'records.field.chooseFileFor', { field: label })} aria-invalid={invalid || undefined} onUpload={() => input.current?.click()}>
        {held ? <Icon icon={Pencil} size="sm" /> : t('records.field.chooseFile')}
      </FileSource>
      {held && clearable ? (
        <Button type="button" size="icon-sm" variant="ghost" aria-label={t('records.field.clearOne', { field: label })} onClick={() => onSave(null)}>
          <Icon icon={X} size="sm" />
        </Button>
      ) : null}
    </div>
  );
}
