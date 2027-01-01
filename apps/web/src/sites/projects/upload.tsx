// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Notice } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { ExternalLink, FileUp, FolderOpen } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { errorOf, fileToBase64 } from '../../money/common.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { Project } from '../types.ts';
import { UnheardForms } from './unheard-forms.tsx';

type Picked = { file: File; path: string };

async function collect(entry: FileSystemEntry, prefix: string, files: Picked[]): Promise<void> {
  const path = prefix + entry.name;
  if (entry.isFile) {
    const file = await new Promise<File>((resolve, reject) => (entry as FileSystemFileEntry).file(resolve, reject));
    files.push({ path, file });
    return;
  }
  const reader = (entry as FileSystemDirectoryEntry).createReader();
  while (files.length <= 500) {
    const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
    if (!batch.length) return;
    for (const child of batch) await collect(child, path + '/', files);
  }
}

export function UploadSite({ subAccountId, project }: { subAccountId: string; project?: Project }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const single = useRef<HTMLInputElement>(null);
  const folder = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  const [files, setFiles] = useState<Picked[]>([]);
  const [name, setName] = useState('');
  const [analytics, setAnalytics] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problems, setProblems] = useState<string[]>([]);
  const [made, setMade] = useState<ToolOutput<'sites.projects.upload'> | null>(null);
  const title = t(project ? 'sites.upload.replace' : 'sites.upload.title');
  const select = (next: Picked[]) => {
    setFiles(next);
    setProblems([]);
    const first = next[0]?.path.split('/')[0];
    if (first && !name) setName(first.replace(/\.(zip|html?)$/i, ''));
  };
  const choose = (input: HTMLInputElement) => {
    select(Array.from(input.files ?? [], (file) => ({ file, path: file.webkitRelativePath || file.name })));
    input.value = '';
  };
  const drop = async (data: DataTransfer) => {
    if (busy) return;
    setBusy(true);
    try {
      const entries = [...data.items].map((item) => item.webkitGetAsEntry?.()).filter((entry): entry is FileSystemEntry => !!entry);
      if (!entries.length) return select(Array.from(data.files, (file) => ({ file, path: file.name })));
      const next: Picked[] = [];
      for (const entry of entries) await collect(entry, '', next);
      select(next);
    } catch {
      setFiles([]);
      setProblems([t('sites.upload.unreadable')]);
    } finally {
      setBusy(false);
    }
  };
  const submit = async (publish: boolean) => {
    if (!files.length || busy) return;
    if (files.length > 500 || files.reduce((sum, f) => sum + f.file.size, 0) > 20_000_000) return setProblems([t('sites.upload.limit')]);
    setBusy(true);
    setProblems([]);
    try {
      const first = files[0];
      const singleFile = files.length === 1 && first && !first.path.includes('/') ? first.file : null;
      const source = singleFile && /\.zip$/i.test(singleFile.name) ? { zipBase64: await fileToBase64(singleFile) } : {
        files: await Promise.all(files.map(async ({ path, file }) => ({ path: singleFile && /\.html?$/i.test(path) ? 'index.html' : path, contentBase64: await fileToBase64(file) }))),
      };
      const dest = project ? { id: project.id, expectedVersion: project.version } : { name: name.trim() };
      const { data } = await api.change('sites.projects.upload', { ...source, ...dest, publish, analytics });
      api.cache.invalidate(...PROJECT_READS);
      setMade(data);
    } catch (caught) {
      const error = errorOf(caught);
      setProblems(error.body.fields?.length ? error.body.fields.map((p) => p.message) : [error.message]);
    } finally {
      setBusy(false);
    }
  };
  return <>
    <Button onClick={() => { select([]); setName(''); setMade(null); setAnalytics(false); setOpen(true); }} data-testid="site-upload">
      <Icon icon={FileUp} size="sm" />{title}
    </Button>
    <Dialog open={open} onOpenChange={(next) => { if (!busy) setOpen(next); }}>
      <DialogContent title={title} closeLabel={t('shell.close')}>
        {made ? <div className="flex flex-col gap-3">
          <span className="text-body-medium">{t('sites.upload.accepted', { count: made.accepted.length })}</span>
          <ul className="max-h-40 overflow-auto text-small text-text-muted">{made.accepted.map((path) => <li key={path}>{path}</li>)}</ul>
          <UnheardForms project={made.project} onAsk={() => setOpen(false)} />
          {made.url && made.project.live?.version === made.project.version ?
            <a href={made.url} className="inline-flex items-center gap-1 break-all text-link underline" target="_blank" rel="noopener noreferrer">{made.url}<Icon icon={ExternalLink} size="xs" /></a>
            : <span>{t('sites.upload.saved')}</span>}
          <Button variant="primary" onClick={() => { setOpen(false); void navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: made.project.id }, search: { view: 'domain' } }); }}>{t('sites.upload.domains')}</Button>
        </div> : <div className="flex flex-col gap-4" aria-busy={busy}>
          <div className="flex flex-col items-center gap-3 rounded-lg border border-dashed border-border p-5 text-center" onDragOver={(e) => e.preventDefault()} onDrop={(e) => { e.preventDefault(); void drop(e.dataTransfer); }}>
            <Icon icon={FolderOpen} size="md" />
            <span className="text-body-medium">{t('sites.upload.drop')}</span>
            <span className="text-small text-text-muted">{t('sites.upload.limit')}</span>
            <div className="flex flex-wrap gap-2">
              <Button disabled={busy} onClick={() => single.current?.click()}>{t('sites.upload.file')}</Button>
              <Button disabled={busy} onClick={() => folder.current?.click()}>{t('sites.upload.folder')}</Button>
            </div>
            <input hidden ref={single} type="file" accept=".html,.htm,.zip" onChange={(e) => choose(e.currentTarget)} />
            <input hidden ref={folder} type="file" multiple {...{ webkitdirectory: '' }} onChange={(e) => choose(e.currentTarget)} />
            {files.length ? <span className="break-all text-small">{files.length === 1 ? files[0]?.path : t('sites.upload.chosen', { count: files.length })}</span> : null}
          </div>
          {!project ? <FieldRow label={t('sites.create.name')} htmlFor="upload-name">
            <Input id="upload-name" value={name} maxLength={255} onChange={(e) => setName(e.target.value)} />
          </FieldRow> : null}
          <div className="flex items-center gap-2">
            <Checkbox id="upload-analytics" checked={analytics} onCheckedChange={(v) => setAnalytics(v === true)} />
            <Label htmlFor="upload-analytics">{t('sites.upload.analytics')}</Label>
          </div>
          {problems.length ? <div className="max-h-44 overflow-auto"><Notice tone="danger" title={t('sites.upload.refused')} description={problems.join(' ')} /></div> : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button disabled={busy || !files.length || (!project && !name.trim())} onClick={() => void submit(false)}>{t('sites.upload.draft')}</Button>
            <Button variant="primary" disabled={busy || !files.length || (!project && !name.trim())} onClick={() => void submit(true)}>{t(busy ? 'sites.upload.busy' : 'sites.upload.publish')}</Button>
          </div>
        </div>}
      </DialogContent>
    </Dialog>
  </>;
}
