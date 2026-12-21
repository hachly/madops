// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { MoreHorizontal } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { Project, SiteNode } from '../types.ts';
import { usePageFile } from './page-extras.tsx';
import { CopyButton } from './site-parts.tsx';
import { ReadNotice } from '../../settings/access.tsx';

type Block = ToolOutput<'sites.blocks.list'>['blocks'][number];

const READS = ['sites.blocks.list', 'sites.blocks.usage', ...PROJECT_READS, 'sites.files.read'];

function wordsIn(node: SiteNode): string {
  const own = ['text', 'title', 'label', 'alt', 'name'].map((k) => node.props?.[k]).find((v): v is string => typeof v === 'string' && v.trim() !== '');
  if (own) return own;
  for (const child of node.children ?? []) {
    const found = wordsIn(child);
    if (found) return found;
  }
  return '';
}

export function BlocksPart({ project }: { project: Project }) {
  const { t } = useApp();
  const list = useToolQuery('sites.blocks.list', {});
  const [renaming, setRenaming] = useState<Block | null>(null);
  const [using, setUsing] = useState<Block | null>(null);
  const act = useAct();
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-blocks-view">
      <h2 className="text-title-sm text-text">{t('sites.blocks.title')}</h2>
      <SaveBlockCard project={project} />
      {list.data && list.data.blocks.length === 0 ? null : (
      <Card title={t('sites.blocks.list')}>
        <div className="flex flex-col gap-2 p-3">
          {list.error && !list.data ? <ReadNotice title={t('sites.list.readError')} error={list.error} /> : null}
          {!list.data && !list.error ? <Skeleton className="h-row w-full" /> : null}
          {list.data && list.data.blocks.length > 0 ? (
            <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="block-list">
              {list.data.blocks.map((b) => (
                <li key={b.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2" data-testid="block-row">
                  <div className="flex min-w-0 flex-1 basis-48 flex-col">
                    <span className="truncate text-body-medium text-text">{b.name}</span>
                    <span className="flex min-w-0 items-center gap-1">
                      <Mono className="truncate text-mono-meta text-text-muted">{b.id}</Mono>
                      <CopyButton text={b.id} />
                    </span>
                  </div>
                  <Badge tone={b.kind === 'global' ? 'accent' : 'neutral'}>{t(`sites.blocks.kind.${b.kind}` as MessageKey)}</Badge>
                  <Menu>
                    <MenuTrigger asChild>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.list.projectActions', { name: b.name })} data-testid="block-actions">
                        <Icon icon={MoreHorizontal} size="sm" />
                      </Button>
                    </MenuTrigger>
                    <MenuContent>
                      {b.kind === 'global' ? <MenuItem onSelect={() => setUsing(b)}>{t('sites.blocks.usage')}</MenuItem> : null}
                      <MenuItem onSelect={() => setRenaming(b)} data-testid="block-rename">
                        {t('sites.rename.title')}
                      </MenuItem>
                      <MenuSeparator />
                      <MenuItem className="text-danger" onSelect={() => void act({ tool: 'sites.blocks.update', input: { id: b.id, delete: true }, done: () => t('sites.blocks.deleted', { name: b.name }), refresh: READS })} data-testid="block-delete">
                        {t('sites.list.delete')}
                      </MenuItem>
                    </MenuContent>
                  </Menu>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      </Card>
      )}
      {renaming ? <RenameBlock block={renaming} onClose={() => setRenaming(null)} /> : null}
      {using ? <UsageDialog block={using} onClose={() => setUsing(null)} /> : null}
    </section>
  );
}

function SaveBlockCard({ project }: { project: Project }) {
  const { t } = useApp();
  const act = useAct();
  const [pageId, setPageId] = useState(project.pages[0]?.id ?? '');
  const [path, setPath] = useState('');
  const [name, setName] = useState('');
  const [kind, setKind] = useState<'global' | 'saved'>('global');
  const [error, setError] = useState<ToolCallError | null>(null);
  const { file } = usePageFile(project, pageId);
  const parts = (file?.body ?? []).map((node, i) => ({ path: `body.${i}`, label: `${i + 1}. ${t(`sites.postBody.kept.${node.type === 'block' ? 'block' : 'section'}` as MessageKey)}${wordsIn(node) ? `: ${wordsIn(node).slice(0, 60)}` : ''}`, block: node.type === 'block' }));
  const save = async () => {
    const done = await act({
      tool: 'sites.blocks.save',
      input: { projectId: project.id, pageId, path, name: name.trim(), kind },
      done: () => t('sites.blocks.saved', { name: name.trim() }),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done) {
      setName('');
      setPath('');
      setError(null);
    }
  };
  return (
    <Card title={t('sites.blocks.save')}>
      <form
        className="flex flex-col gap-1 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          if (path && name.trim()) void save();
        }}
        data-testid="block-save-form"
      >
        {error?.beyond('name') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.beyond('name')} /> : null}
        <FieldRow label={t('sites.blocks.page')} htmlFor="block-page">
          <Select
            value={pageId}
            onValueChange={(v) => {
              setPageId(v);
              setPath('');
            }}
          >
            <SelectTrigger id="block-page">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {project.pages.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        <FieldRow label={t('sites.blocks.part')} htmlFor="block-part">
          <Select value={path} onValueChange={setPath}>
            <SelectTrigger id="block-part" data-testid="block-part">
              <SelectValue placeholder={parts.length ? t('sites.blocks.choosePart') : t('sites.blocks.noParts')} />
            </SelectTrigger>
            <SelectContent>
              {parts.map((p) => (
                <SelectItem key={p.path} value={p.path} disabled={p.block}>
                  {p.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        <FieldRow label={t('sites.create.name')} htmlFor="block-name" error={error?.fieldMessage('name') ?? null}>
          <Input id="block-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="block-name" />
        </FieldRow>
        <FieldRow label={t('sites.blocks.kindLabel')} htmlFor="block-kind">
          <Select value={kind} onValueChange={(v) => setKind(v === 'saved' ? 'saved' : 'global')}>
            <SelectTrigger id="block-kind" data-testid="block-kind">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="global">{t('sites.blocks.kind.global')}</SelectItem>
              <SelectItem value="saved">{t('sites.blocks.kind.saved')}</SelectItem>
            </SelectContent>
          </Select>
        </FieldRow>
        <p className="text-caption text-text-muted">{kind === 'global' ? t('sites.blocks.globalNote') : t('sites.blocks.savedNote')}</p>
        <div className="flex justify-end pt-1">
          <Button type="submit" variant="primary" disabled={!path || !name.trim()} data-testid="block-save">
            {t('sites.blocks.saveSubmit')}
          </Button>
        </div>
      </form>
    </Card>
  );
}

function RenameBlock({ block, onClose }: { block: Block; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState(block.name);
  const submit = async () => {
    const done = await act({ tool: 'sites.blocks.update', input: { id: block.id, name: name.trim() }, done: () => t('sites.rename.done', { name: name.trim() }), refresh: READS });
    if (done) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.rename.title')} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void submit();
          }}
        >
          <FieldRow label={t('sites.create.name')} htmlFor="block-rename-name">
            <Input id="block-rename-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="block-rename-name" />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!name.trim() || name.trim() === block.name} data-testid="block-rename-submit">
              {t('sites.rename.submit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function UsageDialog({ block, onClose }: { block: Block; onClose: () => void }) {
  const { t } = useApp();
  const read = useToolQuery('sites.blocks.usage', { id: block.id });
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.blocks.usageOf', { name: block.name })} closeLabel={t('shell.close')} data-testid="block-usage">
        {read.error ? <ReadNotice title={t('sites.list.readError')} error={read.error} /> : null}
        {!read.data && !read.error ? <Skeleton className="h-row w-full" /> : null}
        {read.data && read.data.uses.length === 0 ? <p className="text-body text-text-muted">{t('sites.blocks.unused')}</p> : null}
        {read.data && read.data.uses.length > 0 ? (
          <ul className="flex flex-col divide-y divide-border">
            {read.data.uses.map((u) => (
              <li key={`${u.projectId}-${u.pageId}`} className="flex items-center gap-2 py-2">
                <span className="min-w-0 flex-1 truncate text-body text-text">{u.projectName}</span>
                {u.published ? <Badge tone="success">{t('sites.status.published')}</Badge> : <Badge>{t('sites.status.draft')}</Badge>}
              </li>
            ))}
          </ul>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
