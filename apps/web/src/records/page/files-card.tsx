// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Skeleton } from '@mados/ui';
import { Download, Ellipsis, FileUp, FolderPlus, Paperclip, Trash2, UserRoundCheck } from 'lucide-react';
import { useRef, useState, type ChangeEvent } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useFileLink } from '../../shared/contact-avatar.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { FileSource, openRecordFile, uploadOf, useContactFiles } from '../field-files.tsx';
import { FolderItem, FolderNameForm, FolderPath, MoveMenu, folderPath } from '../folders.tsx';
import type { RecordFile, RecordRow } from '../types.ts';
import { useToast } from '../../shell/toasts.tsx';
import { useChange } from './side-cards.tsx';

function sizeText(bytes: number, number: (n: number) => string, t: ReturnType<typeof useApp>['t']): string {
  if (bytes >= 1024 * 1024) return t('records.files.mb', { size: number(Math.round((bytes / 1024 / 1024) * 10) / 10) });
  if (bytes >= 1024) return t('records.files.kb', { size: number(Math.round(bytes / 1024)) });
  return t('records.files.bytes', { size: number(bytes) });
}

const SHARING = ['memberships.portal.get', 'memberships.members.list', 'memberships.portal.files.list', 'memberships.portal.files.share', 'memberships.portal.files.unshare'] as const;

export function useSharing(contactId: string | null) {
  const { may, probe } = useMay(contactId ? SHARING : [], { failedIsNone: true });
  const allowed = contactId !== null && SHARING.every((tool) => may?.has(tool));
  const portal = useToolQuery('memberships.portal.get', allowed ? {} : null);
  const open = portal.data?.enabled && portal.data.published && portal.data.parts.files;
  const members = useToolQuery('memberships.members.list', open ? { includeRemoved: true } : null);
  const member = members.data?.members.some((m) => m.contactId === contactId && (m.status === 'active' || m.status === 'invited'));
  const seen = useToolQuery('memberships.portal.files.list', contactId && open && member ? { contactId } : null);
  return { seen: open && member ? (seen.data ?? null) : null, probe };
}

const PICTURE = /^image\/(jpeg|png|webp|gif|avif)$/;

function FilePicture({ file }: { file: RecordFile }) {
  const link = useFileLink(file.id);
  return link ? <img src={link} alt="" loading="lazy" className="size-14 rounded-sm bg-chip object-cover" /> : <span className="block size-14 rounded-sm bg-chip" />;
}

export function FilesCard({ recordId, contact = false, row = null }: { recordId: string; contact?: boolean; row?: RecordRow | null }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const toast = useToast();
  const { may, probe } = useMay(['records.files.upload', 'records.files.move', 'records.files.delete', 'records.files.folders.create', 'records.files.folders.update', 'records.files.folders.delete'], { failedIsNone: true });
  const canCreate = mayShow(may, 'records.files.folders.create');
  const canRename = mayShow(may, 'records.files.folders.update');
  const files = useToolQuery('records.files.list', { recordId });
  const { seen, probe: sharingProbe } = useSharing(contact ? recordId : null);
  const onContact = useContactFiles(row);
  const input = useRef<HTMLInputElement>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [adding, setAdding] = useState<{ at: number; of: number } | null>(null);
  const [folderId, setFolderId] = useState<string | null>(null);
  const [naming, setNaming] = useState<{ id: string | null; name: string } | null>(null);
  const refresh = () => api.cache.invalidate('records.files.list', 'memberships.portal.files.list');
  const folders = files.data?.folders ?? [];
  const open = folders.find((f) => f.id === folderId) ?? null;
  const at = open ? open.id : null;
  const path = folderPath(folders, at);

  const upload = async (event: ChangeEvent<HTMLInputElement>) => {
    const picked = [...(event.target.files ?? [])];
    event.target.value = '';
    setProblem(null);
    const refused: string[] = [];
    for (const [i, file] of picked.entries()) {
      setAdding({ at: i + 1, of: picked.length });
      try {
        const input = await uploadOf(recordId, file, at ? { folderId: at } : {});
        if (picked.length === 1) await change({ tool: 'records.files.upload', input, done: t('records.files.uploaded', { name: file.name }), after: refresh });
        else await api.change('records.files.upload', input).then(refresh);
      } catch (error) {
        refused.push(t('records.files.notUploaded', { name: file.name, reason: (error as Error).message }));
      }
    }
    setAdding(null);
    if (refused.length > 0) setProblem(refused.join(' '));
    else if (picked.length > 1) toast({ message: t('records.files.uploadedMany', { count: picked.length }) });
  };

  const attach = (file: RecordFile) =>
    void change({ tool: 'records.files.attach', input: { fileId: file.id, recordId, ...(at ? { folderId: at } : {}) }, done: t('records.files.added', { name: file.name }), after: refresh });

  const openFile = async (file: RecordFile) => {
    try {
      await openRecordFile(api, file.id);
    } catch (error) {
      setProblem((error as Error).message);
    }
  };

  const saveName = async () => {
    if (!naming || !naming.name.trim()) return;
    const name = naming.name.trim();
    const done = await change({
      tool: naming.id ? 'records.files.folders.update' : 'records.files.folders.create',
      input: naming.id ? { id: naming.id, name } : { recordId, name, ...(at ? { parentId: at } : {}) },
      done: naming.id ? t('records.files.folderRenamed', { name }) : t('records.files.folderMade', { name }),
      after: refresh,
    });
    if (done) setNaming(null);
  };

  const share = (file: RecordFile, on: boolean) =>
    void change({
      tool: on ? 'memberships.portal.files.share' : 'memberships.portal.files.unshare',
      input: { contactId: recordId, fileIds: [file.id] },
      done: t(on ? 'records.files.shared' : 'records.files.unshared', { name: file.name }),
      after: refresh,
    });
  const remove = (file: RecordFile) =>
    void change({
      tool: 'records.files.delete',
      input: { fileId: file.id },
      done: ({ alsoOn }) => (alsoOn.length > 0 ? t('records.files.deletedHere', { name: file.name, records: format.list(alsoOn) }) : t('records.files.deleted', { name: file.name })),
      after: refresh,
    });

  const subfolders = folders.filter((f) => f.parentId === at);
  const live = files.data?.files.filter((f) => f.deletedAt === null && f.folderId === at) ?? [];
  return (
    <Card
      title={t('records.files.title')}
      data-testid="files-card"
      actions={
        <>
          {canCreate ? (
            <Button size="sm" variant="ghost" onClick={() => setNaming({ id: null, name: '' })} data-testid="files-new-folder">
              <Icon icon={FolderPlus} size="sm" />
              <span className="max-2xl:sr-only">{t('records.files.newFolder')}</span>
            </Button>
          ) : null}
          {mayShow(may, 'records.files.upload') ? (
            <>
              <input ref={input} type="file" multiple className="sr-only" tabIndex={-1} aria-hidden onChange={(e) => void upload(e)} />
              <FileSource files={onContact} onUpload={() => input.current?.click()} onPick={attach} size="sm" variant="ghost" disabled={adding !== null} data-testid="files-add">
                <Icon icon={FileUp} size="sm" />
                {adding && adding.of > 1 ? t('records.files.uploading', { at: adding.at, of: adding.of }) : t(onContact.length > 0 ? 'records.files.add' : 'records.files.upload')}
              </FileSource>
            </>
          ) : null}
        </>
      }
    >
      {probe}
      {sharingProbe}
      <div className="flex flex-col p-1">
        {problem ? <Notice tone="danger" className="m-2" title={t('records.files.problem')} description={problem} /> : null}
        <div className="px-2 py-1 empty:hidden">
          <FolderPath path={path} top={t('records.files.top')} onOpen={setFolderId} testId="files-path" />
        </div>
        {naming && (naming.id ? canRename : canCreate) ? (
          <div className="px-2 py-1">
            <FolderNameForm value={naming.name} onChange={(name) => setNaming({ ...naming, name })} onSave={() => void saveName()} onCancel={() => setNaming(null)} testId="files-folder" />
          </div>
        ) : null}
        {files.loading ? (
          <div className="p-2">
            <Skeleton className="w-1/2" />
          </div>
        ) : live.length === 0 && subfolders.length === 0 ? (
          <p className="px-2 py-2 text-small text-text-muted">{open ? t('records.files.emptyFolder') : t('records.files.none')}</p>
        ) : (
          <ul>
            {subfolders.map((folder) => (
              <li key={folder.id} className="group flex h-row items-center gap-2 rounded-sm px-2 hover:bg-hover" data-testid="files-folder" data-name={folder.name}>
                <FolderItem
                  folder={folder}
                  onOpen={() => setFolderId(folder.id)}
                  onRename={canRename ? () => setNaming({ id: folder.id, name: folder.name }) : null}
                  onDelete={mayShow(may, 'records.files.folders.delete') ? () => void change({ tool: 'records.files.folders.delete', input: { id: folder.id }, done: t('records.files.folderDeleted', { name: folder.name }), after: refresh }) : null}
                  deleteLabel={t('records.files.deleteFolder')}
                  testId="files-folder"
                />
              </li>
            ))}
            {live.map((file) => {
              const shared = seen?.shares.some((s) => s.targetId === file.id) ?? false;
              const visible = shared || seen?.files.some((f) => f.sourceFileId === file.id) || seen?.sent.some((f) => f.id === file.id);
              return (
                <li key={file.id} className="group flex min-h-row items-center gap-2 rounded-sm px-2 py-0.5 hover:bg-hover" data-testid="files-file" data-name={file.name}>
                  {!file.erased && PICTURE.test(file.contentType) ? (
                    <button type="button" className="shrink-0" aria-label={t('records.files.open', { name: file.name })} onClick={() => void openFile(file)} data-testid="files-picture">
                      <FilePicture file={file} />
                    </button>
                  ) : (
                    <Icon icon={Paperclip} size="sm" className="shrink-0 text-text-muted" />
                  )}
                  {file.erased ? (
                    <span className="min-w-0 flex-1 truncate text-body text-text-muted">{t('records.files.erased')}</span>
                  ) : (
                    <button type="button" className="min-w-0 flex-1 truncate text-start text-body text-text hover:underline" onClick={() => void openFile(file)}>
                      {file.name}
                    </button>
                  )}
                  {visible ? (
                    <span role="img" aria-label={t('records.files.clientSees')} title={t('records.files.clientSees')} data-testid="files-client-sees">
                      <Icon icon={UserRoundCheck} size="sm" className="text-text-muted" />
                    </span>
                  ) : null}
                  {file.erased ? null : (
                    <>
                      <Mono className="text-mono-meta text-text-muted">{sizeText(file.size, format.number, t)}</Mono>
                      <Button size="icon-sm" variant="ghost" aria-label={t('records.files.open', { name: file.name })} onClick={() => void openFile(file)}>
                        <Icon icon={Download} size="sm" />
                      </Button>
                    </>
                  )}
                  {mayShow(may, 'records.files.move') ? (
                    <MoveMenu
                      folders={folders}
                      at={at}
                      label={t('records.files.moveName', { name: file.name })}
                      top={t('records.files.toTop')}
                      onMove={(folderId) =>
                        void change({
                          tool: 'records.files.move',
                          input: { fileId: file.id, folderId },
                          done: folderId === null ? t('records.files.movedTop', { name: file.name }) : t('records.files.moved', { name: file.name, folder: folders.find((f) => f.id === folderId)?.name ?? '' }),
                          after: refresh,
                        })
                      }
                      testId="files-move"
                    />
                  ) : null}
                  {seen && !file.erased && (shared || !visible) ? (
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('records.files.menu', { name: file.name })} data-testid="files-menu">
                          <Icon icon={Ellipsis} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent align="end">
                        <MenuItem onSelect={() => share(file, !shared)} data-testid={shared ? 'files-unshare' : 'files-share'}>
                          {t(shared ? 'records.files.unshare' : 'records.files.share')}
                        </MenuItem>
                        {mayShow(may, 'records.files.delete') ? (
                          <MenuItem className="text-danger" onSelect={() => remove(file)} data-testid="files-delete">
                            {t('records.files.deleteFile')}
                          </MenuItem>
                        ) : null}
                      </MenuContent>
                    </Menu>
                  ) : mayShow(may, 'records.files.delete') ? (
                    <Button size="icon-sm" variant="ghost" aria-label={t('records.files.delete', { name: file.name })} onClick={() => remove(file)}>
                      <Icon icon={Trash2} size="sm" />
                    </Button>
                  ) : null}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </Card>
  );
}
