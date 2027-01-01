// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, type ChoiceCardOption, ChoiceCards, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Switch, Textarea } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ExternalLink, FileText, Mail, MoreHorizontal, PartyPopper, PencilRuler, Presentation, Tag } from 'lucide-react';
import { useState } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { PictureInput } from '../../money/picture-input.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { PageWarning, Project, SitePage } from '../types.ts';
import { usePreview } from './actions.tsx';
import { SchemaCard, SplitTestCard } from './page-extras.tsx';

export function pathFrom(name: string): string {
  const slug = name
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return `/${slug}`;
}

export function PageDetail({ project, page, subAccountId }: { project: Project; page: SitePage; subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const preview = usePreview();
  const index = project.pages.findIndex((p) => p.id === page.id);
  const liveUrl = project.live ? new URL(page.path, project.live.url).toString() : null;

  const move = (after: string | null) =>
    void act({ tool: 'sites.pages.update', input: { projectId: project.id, pageId: page.id, after, expectedVersion: project.version }, done: () => t('sites.page.moved', { name: page.name }), refresh: PROJECT_READS });
  const before = index > 1 ? (project.pages[index - 2]?.id ?? null) : null;
  const below = project.pages[index + 1]?.id;

  return (
    <div className="flex max-w-3xl flex-col gap-4" data-testid="page-detail" data-page-id={page.id}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h2 className="truncate text-title-sm text-text">{page.name}</h2>
          {liveUrl ? (
            <a href={liveUrl} target="_blank" rel="noopener noreferrer" className="inline-flex min-w-0 items-center gap-1 text-text-muted hover:text-text hover:underline">
              <Mono className="truncate text-mono-meta">{liveUrl}</Mono>
              <Icon icon={ExternalLink} size="xs" className="shrink-0" />
            </a>
          ) : (
            <Mono className="text-mono-meta text-text-muted">{page.path}</Mono>
          )}
        </div>
        <div className="flex items-center gap-2">
          <Button asChild variant="primary">
            <Link to="/s/$subAccountId/sites/$projectId/editor" params={{ subAccountId, projectId: project.id }} search={{ page: page.id }} data-testid="edit-page">
              <Icon icon={PencilRuler} size="sm" />
              {t('sites.page.edit')}
            </Link>
          </Button>
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon" variant="secondary" aria-label={t('sites.page.actions', { name: page.name })} data-testid="page-actions">
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem onSelect={() => void preview({ projectId: project.id, pageId: page.id })}>{t('sites.page.preview')}</MenuItem>
              <MenuItem
                onSelect={() =>
                  void act({
                    tool: 'sites.pages.create',
                    input: { projectId: project.id, name: t('sites.page.copyName', { name: page.name }), path: `${page.path === '/' ? '' : page.path}/copy`, after: page.id, duplicateOf: page.id, expectedVersion: project.version },
                    done: () => t('sites.page.duplicated', { name: page.name }),
                    refresh: PROJECT_READS,
                  })
                }
                data-testid="page-duplicate"
              >
                {t('sites.page.duplicate')}
              </MenuItem>
              <MenuItem disabled={index <= 0} onSelect={() => move(before)} data-testid="page-move-up">
                {t('sites.page.moveUp')}
              </MenuItem>
              <MenuItem disabled={below === undefined} onSelect={() => (below ? move(below) : undefined)} data-testid="page-move-down">
                {t('sites.page.moveDown')}
              </MenuItem>
              <MenuSeparator />
              <MenuItem
                className="text-danger"
                disabled={project.pages.length <= 1}
                onSelect={() => void act({ tool: 'sites.pages.delete', input: { projectId: project.id, pageId: page.id, expectedVersion: project.version }, done: () => t('sites.page.deleted', { name: page.name }), refresh: PROJECT_READS })}
                data-testid="page-delete"
              >
                {t('sites.page.delete')}
              </MenuItem>
            </MenuContent>
          </Menu>
        </div>
      </div>
      <PageSettings key={page.id} project={project} page={page} />
      <SchemaCard project={project} page={page} />
      <SplitTestCard project={project} page={page} />
    </div>
  );
}

export function PageSettings({ project, page, onSaved }: { project: Project; page: SitePage; onSaved?: (saved: Project) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState(page.name);
  const [path, setPath] = useState(page.path);
  const [title, setTitle] = useState(page.seo.title ?? '');
  const [description, setDescription] = useState(page.seo.description ?? '');
  const [image, setImage] = useState(page.seo.image ?? '');
  const [canonical, setCanonical] = useState(page.seo.canonical ?? '');
  const [noindex, setNoindex] = useState(page.seo.noindex);
  const [notFound, setNotFound] = useState(page.notFound);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [warnings, setWarnings] = useState<PageWarning[]>([]);
  const [busy, setBusy] = useState(false);
  const seo = { title: title.trim() || null, description: description.trim() || null, image: image.trim() || null, canonical: canonical.trim() || null, noindex };
  const seoChanged = seo.title !== page.seo.title || seo.description !== page.seo.description || seo.image !== page.seo.image || seo.canonical !== page.seo.canonical || seo.noindex !== page.seo.noindex;
  const dirty = name.trim() !== page.name || path.trim() !== page.path || seoChanged || notFound !== page.notFound;

  const save = async () => {
    setBusy(true);
    setError(null);
    const input = {
      projectId: project.id,
      pageId: page.id,
      expectedVersion: project.version,
      ...(name.trim() !== page.name ? { name: name.trim() } : {}),
      ...(path.trim() !== page.path ? { path: path.trim() } : {}),
      ...(seoChanged ? { seo } : {}),
      ...(notFound !== page.notFound ? { notFound } : {}),
    };
    const data = await act({
      tool: 'sites.pages.update',
      input,
      done: () => t('sites.page.saved', { name: name.trim() }),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (data) {
      setWarnings(data.warnings.filter((w) => w.pageId === page.id));
      onSaved?.(data.project);
    }
    setBusy(false);
  };
  const fieldError = (key: string) => error?.fieldMessage(key) ?? null;
  const general = error && !['name', 'path', 'seo'].some((k) => fieldError(k)) ? error : null;
  const id = (key: string) => `page-${page.id}-${key}`;

  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
      data-testid="page-settings"
    >
      {general ? <Notice tone="danger" title={t('sites.page.notSaved')} description={general.message} data-testid="page-save-error" /> : null}
      <Card title={t('sites.page.settings')}>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.page.name')} htmlFor={id('name')} error={fieldError('name')}>
            <Input id={id('name')} value={name} onChange={(e) => setName(e.target.value)} data-testid="page-name" />
          </FieldRow>
          <FieldRow label={t('sites.page.path')} htmlFor={id('path')} error={fieldError('path')}>
            <Input id={id('path')} className="font-mono" value={path} onChange={(e) => setPath(e.target.value)} data-testid="page-path" />
          </FieldRow>
          <FieldRow label={t('sites.page.notFound')} htmlFor={id('not-found')}>
            <div className="flex min-h-control items-center">
              <Switch id={id('not-found')} checked={notFound} onCheckedChange={setNotFound} data-testid="page-not-found" />
            </div>
          </FieldRow>
        </div>
      </Card>
      <Card title={t('sites.page.seo')}>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.page.seoTitle')} htmlFor={id('title')} error={fieldError('seo.title')}>
            <Input id={id('title')} value={title} onChange={(e) => setTitle(e.target.value)} data-testid="page-seo-title" />
          </FieldRow>
          <FieldRow label={t('sites.page.seoDescription')} htmlFor={id('description')} error={fieldError('seo.description')}>
            <Textarea id={id('description')} rows={3} value={description} onChange={(e) => setDescription(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sites.page.seoImage')} htmlFor={id('image')} error={fieldError('seo.image')}>
            <PictureInput id={id('image')} value={image} onChange={setImage} testId="page-seo-image" />
          </FieldRow>
          <FieldRow label={t('sites.page.seoCanonical')} htmlFor={id('canonical')} error={fieldError('seo.canonical')}>
            <Input id={id('canonical')} type="url" inputMode="url" value={canonical} onChange={(e) => setCanonical(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('sites.page.seoHidden')} htmlFor={id('noindex')}>
            <div className="flex min-h-control items-center">
              <Switch id={id('noindex')} checked={noindex} onCheckedChange={setNoindex} />
            </div>
          </FieldRow>
        </div>
      </Card>
      {warnings.length > 0 ? (
        <Notice tone="warning" title={t('sites.page.warnings')} description={warnings.map((w) => w.message).join(' ')} data-testid="page-warnings" />
      ) : null}
      <div className="flex justify-end">
        <Button variant="primary" type="submit" disabled={!dirty || busy || !name.trim() || !path.trim()} data-testid="page-save">
          {t('records.save')}
        </Button>
      </div>
    </form>
  );
}

const PAGE_KINDS = [
  { kind: 'opt-in', icon: Mail },
  { kind: 'sales', icon: Tag },
  { kind: 'webinar', icon: Presentation },
  { kind: 'thank-you', icon: PartyPopper },
  { kind: 'blank', icon: FileText },
] as const;
type PageKind = (typeof PAGE_KINDS)[number]['kind'];

export function AddPageDialog({ open, project, onClose, onAdded }: { open: boolean; project: Project; onClose: () => void; onAdded: (pageId: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [kind, setKind] = useState<PageKind | null>(null);
  const [typed, setName] = useState<string | null>(null);
  const [path, setPath] = useState('');
  const [pathTouched, setPathTouched] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setKind(null);
      setName(null);
      setPath('');
      setPathTouched(false);
      setError(null);
    }
  }
  const steps = project.type === 'funnel';
  const given = kind && kind !== 'blank' ? t(`sites.page.kind.${kind}`) : '';
  const again = project.pages.filter((p) => p.path === pathFrom(given) || p.path.startsWith(`${pathFrom(given)}-`)).length;
  const name = typed ?? (given && again ? `${given} ${again + 1}` : given);
  const options: ChoiceCardOption[] = PAGE_KINDS.map((o) => ({ value: o.kind, icon: o.icon, title: t(`sites.page.kind.${o.kind}`), description: t(`sites.page.kind.${o.kind}.hint`) }));
  const shownPath = pathTouched ? path : name.trim() ? pathFrom(name) : '';
  const submit = async () => {
    setBusy(true);
    setError(null);
    const data = await act({
      tool: 'sites.pages.create',
      input: { projectId: project.id, name: name.trim(), path: shownPath.trim(), kind: kind ?? 'blank', expectedVersion: project.version },
      done: (out) => t('sites.page.added', { name: out.page.name }),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (data) {
      onClose();
      onAdded(data.page.id);
    }
  };
  const fieldError = (key: string) => error?.fieldMessage(key) ?? null;
  const general = error && !fieldError('name') && !fieldError('path') ? error : null;
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={steps ? t('sites.page.addStep') : t('sites.page.add')} closeLabel={t('shell.close')} className="sm:max-w-160" data-testid="add-page-dialog">
        <form
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (kind && name.trim() && shownPath.trim()) void submit();
          }}
        >
          {general ? <Notice tone="danger" title={t('sites.page.notSaved')} description={general.message} /> : null}
          <FieldRow label={t('sites.page.kind')}>
            <ChoiceCards label={t('sites.page.kind')} options={options} value={kind} onValueChange={(value) => setKind(value as PageKind)} itemTestId={(value) => `add-page-${value}`} />
          </FieldRow>
          <FieldRow label={t('sites.page.name')} htmlFor="add-page-name" error={fieldError('name')}>
            <Input id="add-page-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="add-page-name" />
          </FieldRow>
          <FieldRow label={t('sites.page.path')} htmlFor="add-page-path" error={fieldError('path')}>
            <Input
              id="add-page-path"
              className="font-mono"
              value={shownPath}
              onChange={(e) => {
                setPathTouched(true);
                setPath(e.target.value);
              }}
              data-testid="add-page-path"
            />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!kind || !name.trim() || !shownPath.trim() || busy} data-testid="add-page-submit">
              {t('sites.page.addSubmit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
