// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { Copy, Download, EllipsisVertical, FolderInput, Pencil, Trash2, WandSparkles } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { useAct } from '../common.tsx';
import { ImageEditor } from './image-editor.tsx';
import { useSize } from './library.tsx';
import { downloadFile, KIND_ICONS } from './parts.tsx';
import { EDITABLE, extensionOf, MEDIA_READS, type MediaFile } from './types.ts';

export interface FileDetailsProps {
  id: string;
  editing?: boolean;
  onClose: () => void;
  onRename: (file: MediaFile) => void;
  onMove?: (file: MediaFile) => void;
  onDelete: (file: MediaFile) => void;
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-3 gap-3 py-2">
      <dt className="text-text-muted">{label}</dt>
      <dd className="col-span-2 min-w-0 text-text">{children}</dd>
    </div>
  );
}

export function FileDetails({ id, editing: startEditing = false, onClose, onRename, onMove, onDelete }: FileDetailsProps) {
  const { t, format } = useApp();
  const act = useAct();
  const toast = useToast();
  const size = useSize();
  const [editing, setEditing] = useState(startEditing);
  const found = useToolQuery('media.files.get', { id });
  const file = found.data;
  const editable = file !== undefined && file.kind === 'image' && EDITABLE.has(file.contentType) && !file.deletedAt;
  const copy = (url: string) =>
    void navigator.clipboard.writeText(url).then(
      () => toast({ message: t('money.media.copied') }),
      () => toast({ message: t('money.media.copyFailed'), tone: 'danger' }),
    );
  return (
    <Sheet open onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={file?.name ?? t('money.media.file')} closeLabel={t('shell.close')} className="w-full sm:max-w-lg" data-testid="media-details">
        <div className="flex flex-col gap-6">
          {found.error ? <ReadNotice title={t('money.readError')} error={found.error} /> : null}
          {!file ? (
            <Skeleton className="aspect-video w-full" />
          ) : (
            <>
              <div className="flex max-h-80 min-h-40 items-center justify-center overflow-hidden rounded-md bg-chip">
                {file.kind === 'image' ? (
                  <img src={file.link.url} alt={file.name} className="max-h-80 w-full object-contain" data-testid="media-preview" />
                ) : file.kind === 'video' ? (
                  <video src={file.link.url} controls preload="metadata" className="max-h-80 w-full bg-sidebar" aria-label={file.name} data-testid="media-preview-video" />
                ) : file.kind === 'audio' ? (
                  <audio src={file.link.url} controls className="w-full px-4" aria-label={file.name} data-testid="media-preview-audio" />
                ) : (
                  <span className="flex flex-col items-center gap-2 py-10 text-text-muted">
                    <Icon icon={KIND_ICONS[file.kind]} className="size-icon-lg" />
                    <span className="font-mono text-mono-small">{extensionOf(file)}</span>
                  </span>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {editable ? (
                  <Button variant="primary" onClick={() => setEditing(true)} data-testid="media-edit-image">
                    <Icon icon={WandSparkles} size="sm" />
                    {t('money.media.editImage')}
                  </Button>
                ) : null}
                <Button onClick={() => copy(file.publicUrl)} data-testid="media-copy-link">
                  <Icon icon={Copy} size="sm" />
                  {t('money.media.copyLink')}
                </Button>
                <Button onClick={() => void downloadFile(file.publicUrl, file.name).catch(() => toast({ message: t('money.media.downloadFailed', { name: file.name }), tone: 'danger' }))} data-testid="media-download">
                  <Icon icon={Download} size="sm" />
                  {t('money.media.download')}
                </Button>
                <Menu modal={false}>
                  <MenuTrigger asChild>
                    <Button size="icon" aria-label={t('money.media.more')} data-testid="media-details-more">
                      <Icon icon={EllipsisVertical} size="sm" />
                    </Button>
                  </MenuTrigger>
                  <MenuContent className="min-w-48">
                    <MenuItem onSelect={() => onRename(file)}>
                      <Icon icon={Pencil} size="sm" className="text-text-muted" />
                      {t('money.media.rename')}
                    </MenuItem>
                    {onMove && !file.deletedAt ? (
                      <MenuItem onSelect={() => onMove(file)}>
                        <Icon icon={FolderInput} size="sm" className="text-text-muted" />
                        {t('money.media.moveTo')}
                      </MenuItem>
                    ) : null}
                    <MenuSeparator />
                    <MenuItem onSelect={() => onDelete(file)} className="text-danger" data-testid="media-details-delete">
                      <Icon icon={Trash2} size="sm" />
                      {t('money.media.moveToTrash')}
                    </MenuItem>
                  </MenuContent>
                </Menu>
              </div>
              <dl className="flex flex-col divide-y divide-border border-y border-border text-body">
                <Fact label={t('money.media.type')}>
                  <Mono>{file.contentType}</Mono>
                </Fact>
                <Fact label={t('money.media.size')}>
                  <Mono>{size(file.size)}</Mono>
                </Fact>
                {file.width && file.height ? (
                  <Fact label={t('money.media.dimensionsColumn')}>
                    <Mono>{t('money.media.dimensions', { w: file.width, h: file.height })}</Mono>
                  </Fact>
                ) : null}
                <Fact label={t('money.media.added')}>
                  <Mono>{format.dateTime(new Date(file.createdAt))}</Mono>
                </Fact>
                <Fact label={t('money.media.address')}>
                  <Input readOnly value={file.publicUrl} aria-label={t('money.media.address')} className="font-mono text-mono" onFocus={(e) => e.currentTarget.select()} />
                </Fact>
              </dl>
              <section className="flex flex-col gap-2">
                <h3 className="text-body-strong text-text">{t('money.media.usedIn')}</h3>
                {file.usedIn === null ? (
                  <p className="text-body text-text-muted">{t('money.media.usesUnknown')}</p>
                ) : file.usedIn.length === 0 ? (
                  <p className="text-body text-text-muted">{t('money.media.unused')}</p>
                ) : (
                  <ul className="flex flex-col gap-1 text-body">
                    {file.usedIn.map((u) => (
                      <li key={`${u.kind}-${u.id}-${u.name}`} className="first-letter:uppercase">
                        {t('money.media.usedBy', { kind: u.kind.replaceAll('-', ' '), name: u.name })}
                      </li>
                    ))}
                  </ul>
                )}
              </section>
              <section className="flex flex-col gap-2" data-testid="media-versions">
                <h3 className="text-body-strong text-text">{t('money.media.versions')}</h3>
                <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
                  {file.versions.map((v) => (
                    <li key={v.version} className="flex min-h-12 items-center gap-3 px-3 py-2 text-body">
                      <Mono className="text-text">{t('money.media.versionN', { n: v.version })}</Mono>
                      <span className="min-w-0 truncate font-mono text-mono-small text-text-muted">
                        {format.dateTime(new Date(v.createdAt))} · {size(v.size)}
                        {v.width && v.height ? ` · ${t('money.media.dimensions', { w: v.width, h: v.height })}` : ''}
                      </span>
                      {v.current ? (
                        <Badge tone="accent" className="ms-auto">
                          {t('money.media.current')}
                        </Badge>
                      ) : (
                        <Button
                          size="sm"
                          className="ms-auto"
                          onClick={() => void act({ tool: 'media.files.versions.restore', input: { id: file.id, version: v.version }, done: () => t('money.media.versionRestored', { n: v.version }), refresh: MEDIA_READS })}
                        >
                          {t('money.media.restoreVersion')}
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              </section>
            </>
          )}
        </div>
        {file && editing && editable ? <ImageEditor file={file} onClose={() => setEditing(false)} /> : null}
      </SheetContent>
    </Sheet>
  );
}
