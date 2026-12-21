// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, fold, Icon, Input } from '@mados/ui';
import { LayoutTemplate, Share2 } from 'lucide-react';
import { useMemo, useState, type ReactNode } from 'react';
import { Loaded } from '../../account/parts.tsx';
import { useApi } from '../../api/api-context.tsx';
import { useBoot } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import { Pager, useCursorPages } from '../../money/payments/list-parts.tsx';
import { useMay } from '../../shared/may.tsx';
import { SaveAsTemplateDialog } from '../../shared/templates/save-as-template.tsx';
import { AccountScope } from '../../shell/scope.tsx';
import { PROJECT_READS } from '../common.tsx';
import { FORM_TYPES, type Project } from '../types.ts';
import { ShareDialog } from './share.tsx';

const SAVE_TOOL = ['shared-items.create'] as const;

export function useMaySaveTemplate(): { may: boolean | undefined; probe: ReactNode } {
  const { may, probe } = useMay(SAVE_TOOL, { failedIsNone: true });
  return { may: may === undefined ? undefined : (may?.has('shared-items.create') ?? false), probe: <AccountScope>{probe}</AccountScope> };
}

export type TemplateSource = Pick<Project, 'id' | 'type' | 'name' | 'formId'>;

function sourceOf(project: TemplateSource): { kind: 'site' | 'form'; objectId: string } | null {
  if (FORM_TYPES.includes(project.type)) return project.formId ? { kind: 'form', objectId: project.formId } : null;
  return { kind: 'site', objectId: project.id };
}

export const canSaveTemplate = (project: TemplateSource): boolean => sourceOf(project) !== null;

export function SaveTemplateDialog({ project, subAccountId, open, onClose }: { project: TemplateSource; subAccountId: string; open: boolean; onClose: () => void }) {
  const here = useApi();
  const source = sourceOf(project);
  if (!source) return null;
  return (
    <AccountScope>
      <Picker project={project} subAccountId={subAccountId} source={source} open={open} onClose={onClose} onSaved={() => here.cache.invalidate('sites.templates.list', 'templates.list', ...PROJECT_READS)} />
    </AccountScope>
  );
}

const BUSINESSES_PER_PAGE = 10;
const MAX_DESTINATIONS = 500;

function TemplateAudience({ sourceId, selected, onToggle }: { sourceId: string; selected: readonly string[]; onToggle: (id: string, checked: boolean) => void }) {
  const { t, format } = useApp();
  const boot = useBoot();
  const directory = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : undefined;
  const [query, setQuery] = useState('');
  const filter = fold(query.trim());
  const matches = useMemo(() => [...(directory ?? [])]
    .filter(c => !filter || fold(c.name).includes(filter))
    .sort((a, b) => Number(b.id === sourceId) - Number(a.id === sourceId) || a.name.localeCompare(b.name) || a.id.localeCompare(b.id)),
  [directory, filter, sourceId]);
  const pages = useCursorPages(JSON.stringify([sourceId, filter, matches.length]));
  const offset = Number(pages.cursor ?? 0);
  const large = (directory?.length ?? 0) > BUSINESSES_PER_PAGE;
  const atLimit = selected.length >= MAX_DESTINATIONS;
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-2 text-small-medium text-text-secondary">{t('templates.save.showIn')}</legend>
      <Loaded query={boot} rows={2}>{() => (
        <>
          {large || query ? (
            <Input aria-label={t('agency.clients.search')} placeholder={t('agency.clients.search')} value={query}
              onChange={e => setQuery(e.target.value)} onKeyDown={e => { if (e.key === 'Enter') e.preventDefault(); }} data-testid="save-template-business-search" />
          ) : null}
          <div className="flex max-h-60 flex-col gap-2 overflow-y-auto rounded-md border border-border p-3" data-testid="save-template-sub-accounts">
            {matches.length === 0 ? <span className="text-small text-text-muted">{t('agency.clients.noMatch')}</span> : null}
            {matches.slice(offset, offset + BUSINESSES_PER_PAGE).map(c => (
              <label key={c.id} className="flex items-center gap-2 text-body text-text">
                <Checkbox checked={selected.includes(c.id)} disabled={atLimit && !selected.includes(c.id)} onCheckedChange={on => onToggle(c.id, on === true)} data-sub-account={c.name} />
                {c.name}
              </label>
            ))}
          </div>
          {large ? (
            <span className="text-small text-text-muted">{atLimit ? t('templates.save.destinationLimit', { count: format.number(MAX_DESTINATIONS) }) : t('agency.clients.selected', { count: format.number(selected.length) })}</span>
          ) : null}
          <Pager page={pages.page} nextCursor={offset + BUSINESSES_PER_PAGE < matches.length ? String(offset + BUSINESSES_PER_PAGE) : null}
            onNext={pages.next} onPrevious={pages.previous} testId="save-template-business-pages" />
        </>
      )}</Loaded>
    </fieldset>
  );
}

function Picker({ project, subAccountId, source, open, onClose, onSaved }: { project: TemplateSource; subAccountId: string; source: { kind: 'site' | 'form'; objectId: string }; open: boolean; onClose: () => void; onSaved: () => void }) {
  const [link, setLink] = useState<string[]>([subAccountId]);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) setLink([subAccountId]);
  }
  return (
    <SaveAsTemplateDialog
      open={open}
      onClose={onClose}
      defaultName={project.name}
      tool="shared-items.create"
      input={(name) => ({ kind: source.kind, name, from: { subAccountId, objectId: source.objectId }, link })}
      refresh={['shared-items.list']}
      testPrefix="save-template"
      onSaved={onSaved}
    >
      <TemplateAudience sourceId={subAccountId} selected={link}
        onToggle={(id, checked) => setLink(now => checked ? [...now, id] : now.filter(x => x !== id))} />
    </SaveAsTemplateDialog>
  );
}

export function FormTemplateButton({ project, subAccountId }: { project: Project; subAccountId: string }) {
  const { t } = useApp();
  const { may, probe } = useMaySaveTemplate();
  const [open, setOpen] = useState(false);
  if (may === undefined) return probe;
  return (
    <>
      {probe}
      <Button variant="secondary" onClick={() => setOpen(true)} data-testid={may ? 'save-template' : 'project-share'}>
        <Icon icon={may ? LayoutTemplate : Share2} size="sm" />
        <span className="sr-only sm:not-sr-only">{may ? t('templates.save.title') : t('sites.project.share')}</span>
      </Button>
      {may ? <SaveTemplateDialog project={project} subAccountId={subAccountId} open={open} onClose={() => setOpen(false)} /> : <ShareDialog project={project} open={open} onClose={() => setOpen(false)} />}
    </>
  );
}
