// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Mono, Notice, PageHeader, Skeleton, Switch } from '@mados/ui';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { ArrowLeft, ClipboardCheck, Eye, ListChecks, Inbox, Palette, Rocket, Settings2, Share2, Sparkles, Trophy } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { useOpenAssistant } from '../../shell/assistant-panel.tsx';
import { BackToList, StatusBadge, PartButton } from '../common.tsx';
import type { Project } from '../types.ts';
import { ProjectTitle } from '../projects/rename.tsx';
import { FORM_READS, usePaidInto } from './common.ts';
import { DesignEditor, FormPreview } from './design-editor.tsx';
import { FieldsEditor } from './fields-editor.tsx';
import { ResultsEditor } from './results-editor.tsx';
import { FormChecks, FormSettings, FormShare } from './form-parts.tsx';
import { Submissions } from './submissions.tsx';
import type { Form, FormField } from './types.ts';
import { FORM_VIEWS, type FormView } from '../search.ts';
import { FormTemplateButton } from '../project/save-template.tsx';

const ICONS = { fields: ListChecks, design: Palette, results: Trophy, settings: Settings2, checks: ClipboardCheck, submissions: Inbox, share: Share2 } as const;

export function FormProject({ project, subAccountId }: { project: Project; subAccountId: string }) {
  const { t } = useApp();
  const read = useToolQuery('sites.forms.get', project.formId ? { id: project.formId } : null);
  if (!project.formId) return <Notice className="m-6" tone="danger" title={t('sites.form.missing')} />;
  if (read.error && !read.data) return <Notice className="m-6" tone="danger" title={t('sites.list.readError')} description={read.error.message} />;
  if (!read.data)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-row w-full" />
      </div>
    );
  return <FormBuilder key={read.data.id} form={read.data} project={project} subAccountId={subAccountId} />;
}

function FormBuilder({ form, project, subAccountId }: { form: Form; project: Project; subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const search: { view?: string; submission?: string } = useSearch({ strict: false });
  const chosen = search.view !== undefined && (FORM_VIEWS as readonly string[]).includes(search.view);
  const view: FormView = chosen ? (search.view as FormView) : 'fields';
  const go = (next: FormView | null) => void navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: project.id }, search: { ...(next ? { view: next } : {}), type: project.type } });
  const [pending, setPending] = useState<FormField[] | null>(null);
  const [refused, setRefused] = useState<ToolCallError | null>(null);
  const paidInto = usePaidInto(form, pending ?? form.fields);
  const publish = () => {
    setRefused(null);
    void act({
      tool: 'sites.forms.update',
      input: { id: form.id, ...(pending ? { fields: pending } : {}), ...paidInto, publish: true },
      done: () => t('sites.form.published', { name: form.name }),
      refresh: FORM_READS,
      onError: (error) => {
        const aboutFields = view === 'fields' && (error.body.fields ?? []).some((p) => p.path.startsWith('fields.'));
        if (aboutFields) setRefused(error);
        return aboutFields;
      },
    });
  };
  const unpublished = form.changed || pending !== null;
  const openAssistant = useOpenAssistant();
  const askAi = () => openAssistant?.({ about: [{ kind: form.kind, id: form.id, label: form.name }] });
  const openFix = (fix: string) => {
    const here = `/sites/forms/${form.id}#`;
    if (fix.startsWith(here)) {
      const part = fix.slice(here.length).split('/')[0];
      go(part === 'settings' ? 'settings' : part === 'scoring' ? 'results' : 'fields');
    } else void navigate({ href: `/s/${subAccountId}${fix}` });
  };
  const switchOpen = (open: boolean) => void act({ tool: 'sites.forms.update', input: { id: form.id, open }, done: () => (open ? t('sites.form.opened') : t('sites.form.closed')), refresh: FORM_READS });

  return (
    <div className="flex min-h-full flex-col" data-testid="form-builder" data-form-id={form.id}>
      <div className="px-4 pt-3 md:px-6">
        <BackToList subAccountId={subAccountId} type={project.type} />
      </div>
      <PageHeader
        className="flex-wrap"
        title={<ProjectTitle project={{ id: project.id, name: form.name }} />}
        description={
          <span className="flex flex-wrap items-center gap-2">
            <StatusBadge status={form.status} />
            {form.status !== 'draft' && unpublished ? <Mono className="text-mono-meta">{t('sites.project.draftVersion', { version: form.version })}</Mono> : null}
          </span>
        }
        actions={
          <>
            {openAssistant ? (
              <Button variant="secondary" onClick={askAi} data-testid="form-ask-ai">
                <Icon icon={Sparkles} size="sm" />
                <span className="sr-only sm:not-sr-only">{t('sites.design.askAi')}</span>
              </Button>
            ) : null}
            <FormTemplateButton project={project} subAccountId={subAccountId} />
            <Button asChild variant="secondary">
              <a href={form.previewUrl} target="_blank" rel="noopener noreferrer" data-testid="form-preview-button">
                <Icon icon={Eye} size="sm" />
                <span className="sr-only sm:not-sr-only">{t('sites.preview.title')}</span>
              </a>
            </Button>
            {form.status !== 'draft' ? (
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch checked={form.status !== 'closed'} onCheckedChange={switchOpen} aria-label={t('sites.form.acceptAnswers')} data-testid="form-open" />
                <span className="hidden sm:inline">{t('sites.form.acceptAnswers')}</span>
              </label>
            ) : null}
            <Button variant="primary" onClick={publish} disabled={form.status !== 'draft' && !unpublished} data-testid="form-publish">
              <Icon icon={Rocket} size="sm" />
              {form.status === 'draft' ? (
                t('sites.project.publish')
              ) : !unpublished ? (
                t('sites.status.published')
              ) : (
                <>
                  <span className="sm:hidden">{t('sites.project.publish')}</span>
                  <span className="sr-only sm:not-sr-only">{t('sites.project.republish')}</span>
                </>
              )}
            </Button>
          </>
        }
      />
      <div className="flex min-h-0 flex-1 flex-col md:flex-row">
        <aside className={chosen ? 'hidden w-full shrink-0 flex-col gap-0.5 border-border p-4 md:flex md:w-60 md:border-e' : 'flex w-full shrink-0 flex-col gap-0.5 border-border p-4 md:w-60 md:border-e'} aria-label={t('sites.form.parts')}>
          {FORM_VIEWS.filter((part) => part !== 'results' || form.kind === 'quiz').map((part) => (
            <PartButton key={part} current={view === part} onClick={() => go(part)} testId={`form-part-${part}`}>
              <Icon icon={ICONS[part]} size="sm" className="shrink-0 text-text-muted" />
              <span className="truncate">{t(`sites.form.part.${part}` as MessageKey)}</span>
            </PartButton>
          ))}
        </aside>
        <main className={chosen ? 'flex min-w-0 flex-1 flex-col gap-4 p-4 pb-16 md:p-6' : 'hidden min-w-0 flex-1 flex-col gap-4 p-4 pb-16 md:flex md:p-6'}>
          {chosen ? (
            <button type="button" className="inline-flex items-center gap-1 self-start text-small text-text-muted hover:text-text md:hidden" onClick={() => go(null)}>
              <Icon icon={ArrowLeft} size="xs" className="rtl:-scale-x-100" />
              {t('sites.form.parts')}
            </button>
          ) : null}
          {view === 'fields' || view === 'design' || view === 'results' ? (
            <div className="grid min-w-0 gap-6 xl:grid-cols-2">
              <div className="min-w-0">{view === 'fields' ? <FieldsEditor form={form} onPending={setPending} error={refused} setError={setRefused} /> : view === 'results' ? <ResultsEditor key={form.version} form={form} /> : <DesignEditor key={form.version} form={form} />}</div>
              <div className="hidden min-w-0 xl:block">
                <FormPreview form={form} />
              </div>
            </div>
          ) : null}
          {view === 'settings' ? <FormSettings form={form} /> : null}
          {view === 'checks' ? <FormChecks form={form} onFix={openFix} /> : null}
          {view === 'submissions' ? <Submissions form={form} {...(search.submission ? { open: search.submission } : {})} /> : null}
          {view === 'share' ? <FormShare form={form} /> : null}
        </main>
      </div>
    </div>
  );
}

