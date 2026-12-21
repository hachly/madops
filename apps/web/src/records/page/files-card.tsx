// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Mono, Notice, Skeleton } from '@mados/ui';
import { Download, FileUp, FolderPlus, Paperclip, Trash2 } from 'lucide-react';
import { useRef, useState, type ChangeEvent } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { FolderItem, FolderNameForm, FolderPath, MoveMenu, folderPath } from '../folders.tsx';
import type { RecordFile } from '../types.ts';
import { useChange } from './side-cards.tsx';

function readBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result.replace(/^data:[^,]*,/, '') : '');
    reader.onerror = () => reject(reader.error ?? new Error('read'));
    reader.readAsDataURL(file);
  });
}

function sizeText(bytes: number, number: (n: number) => string, t: ReturnType<typeof useApp>['t']): string {
  if (bytes >= 1024 * 1024) return t('records.files.mb', { size: number(Math.round((bytes / 1024 / 1024) * 10) / 10) });
  if (bytes >= 1024) return t('records.files.kb', { size: number(Math.round(bytes / 1024)) });
  return t('records.files.bytes', { size: number(bytes) });
}

export function FilesCard({ recordId }: { recordId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { may, probe } = useMay(['records.files.upload', 'records.files.move', 'records.files.delete', 'records.files.folders.create', 'records.files.folders.update', 'records.files.folders.delete'], { failedIsNone: true });
  const canCreate = mayShow(may, 'records.files.folders.create');
  const canRename = mayShow(may, 'records.files.folders.update');
  const files = useToolQuery('records.files.list', { recordId });
  const input = useRef<HTMLInputElement>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [folderId, setFolderId] = useState<string | null>(null);
  const [naming, setNaming] = useState<{ id: string | null; name: string } | null>(null);
  const refresh = () => api.cache.invalidate('records.files.list');
  const folders = files.data?.folders ?? [];
  const open = folders.find((f) => f.id === folderId) ?? null;
  const at = open ? open.id : null;
  const path = folderPath(folders, at);

  const upload = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = '';
    if (!file) return;
    setProblem(null);
    try {
      const contentBase64 = await readBase64(file);
      await change({
        tool: 'records.files.upload',
        input: { recordId, name: file.name, contentType: file.type || 'application/octet-stream', contentBase64, ...(at ? { folderId: at } : {}) },
        done: t('records.files.uploaded', { name: file.name }),
        after: refresh,
      });
    } catch (error) {
      setProblem((error as Error).message);
    }
  };

  const openFile = async (file: RecordFile) => {
    try {
      const link = await api.call('records.files.link', { fileId: file.id });
      window.open(link.url, '_blank', 'noopener');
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
              <input ref={input} type="file" className="sr-only" tabIndex={-1} aria-hidden onChange={(e) => void upload(e)} />
              <Button size="sm" variant="ghost" onClick={() => input.current?.click()}>
                <Icon icon={FileUp} size="sm" />
                {t('records.files.upload')}
              </Button>
            </>
          ) : null}
        </>
      }
    >
      {probe}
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
            {live.map((file) => (
              <li key={file.id} className="group flex h-row items-center gap-2 rounded-sm px-2 hover:bg-hover" data-testid="files-file" data-name={file.name}>
                <Icon icon={Paperclip} size="sm" className="shrink-0 text-text-muted" />
                <button type="button" className="min-w-0 flex-1 truncate text-start text-body text-text hover:underline" onClick={() => void openFile(file)}>
                  {file.name}
                </button>
                <Mono className="text-mono-meta text-text-muted">{sizeText(file.size, format.number, t)}</Mono>
                <Button size="icon-sm" variant="ghost" aria-label={t('records.files.open', { name: file.name })} onClick={() => void openFile(file)}>
                  <Icon icon={Download} size="sm" />
                </Button>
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
                {mayShow(may, 'records.files.delete') ? (
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    aria-label={t('records.files.delete', { name: file.name })}
                    onClick={() =>
                      void change({
                        tool: 'records.files.delete',
                        input: { fileId: file.id },
                        done: t('records.files.deleted', { name: file.name }),
                        after: refresh,
                      })
                    }
                  >
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}
