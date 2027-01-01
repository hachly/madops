// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, ChoiceCards, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, type ChoiceCardOption } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import type { TemplateCard } from '@mados/shared/templates';
import { useState, type FormEvent } from 'react';
import { today } from '../../i18n/format.ts';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf } from '../../money/common.tsx';
import { CreateFooter, CreateWays, type CreateWay } from '../../shared/create-dialog.tsx';
import { newRepeat, RepeatEditor, type Repeat } from '../../shared/repeat-editor.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { PROJECT_READS, TYPE_ICONS, typeKey } from '../common.tsx';

import { FORM_TYPES, opensInEditor, PROJECT_TYPES, type Project, type ProjectType } from '../types.ts';
import { TemplateField } from '../../shared/templates/template-picker.tsx';

export type StartKind = 'blank' | 'template' | 'import' | 'ai' | 'share';

const STARTS_FROM_PAGES = (type: ProjectType) => !FORM_TYPES.includes(type) && type !== 'webinar';

const STARTS_FROM_TEMPLATES = (type: ProjectType) => STARTS_FROM_PAGES(type) || FORM_TYPES.includes(type);

const shareTokenOf = (link: string) => link.trim().split('/').filter(Boolean).at(-1) ?? '';

export function creation(type: ProjectType, name: string, start: StartKind, template: TemplateCard | null, url: string): { tool: string; input: object } {
  const templateId = template?.id ?? '';
  if (start === 'template' && template?.source === 'shared-item') return { tool: 'sites.projects.create', input: { type, name, start: { kind: 'shared-item', id: templateId } } };
  if (start === 'share') return { tool: 'sites.projects.copy', input: { shareToken: shareTokenOf(url), name } };
  if (type === 'form') return { tool: 'sites.forms.create', input: { name } };
  if (type === 'survey') return { tool: 'sites.surveys.create', input: { name, fields: [] } };
  if (type === 'quiz') return { tool: 'sites.quizzes.create', input: { name, fields: [] } };
  if (type === 'webinar') return { tool: 'sites.webinars.create', input: { name } };
  const from = start === 'template' ? { kind: 'template', templateId } : start === 'import' ? { kind: 'import', url } : { kind: 'blank' };
  return { tool: 'sites.projects.create', input: { type, name, start: from } };
}

export function madeId(data: unknown): string | null {
  const out = data as { id?: unknown; projectId?: unknown; project?: { id?: unknown } };
  if (typeof out.projectId === 'string') return out.projectId;
  if (out.project && typeof out.project.id === 'string') return out.project.id;
  return typeof out.id === 'string' ? out.id : null;
}

type Step = 'way' | 'details';
type Session = NonNullable<ToolInput<'sites.webinars.create'>['sessions']>[number];

interface FirstSession {
  mode: Session['mode'];
  videoId: string;
  when: 'once' | 'repeats';
  startsAt: string | null;
  repeat: Repeat;
  minutes: string;
}

function sessionOf(first: FirstSession): Session | null {
  if (first.mode === 'recording' && first.videoId === '') return null;
  const durationMinutes = Math.max(5, Math.round(Number(first.minutes) || 60));
  const how = { mode: first.mode, ...(first.mode === 'recording' ? { recordingVideoId: first.videoId } : {}), durationMinutes };
  if (first.when === 'once') {
    return first.startsAt === null ? null : { ...how, startsAt: first.startsAt, recurrence: null };
  }
  return first.repeat.rule.trim() === '' ? null : { ...how, startsAt: null, recurrence: { rule: first.repeat.rule, timeZone: first.repeat.timeZone, startsAt: first.repeat.startsAt ?? '18:00' } };
}

export function CreateProjectDialog({ onBrief, open, startWithWebinarAi, initialType, subAccountId, onClose }: { onBrief: () => void; open: boolean; startWithWebinarAi: boolean; initialType: ProjectType | null; subAccountId: string; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const { zone } = useBusinessZone();
  const freshSession = (): FirstSession => ({ mode: 'live', videoId: '', when: 'once', startsAt: null, repeat: newRepeat(zone, today(zone), '18:00'), minutes: '60' });
  const [step, setStep] = useState<Step>('way');
  const [way, setWay] = useState<CreateWay | null>(null);
  const [type, setType] = useState<ProjectType>(initialType ?? 'website');
  const [picking, setPicking] = useState(initialType === null);
  const [name, setName] = useState('');
  const [start, setStart] = useState<StartKind>('blank');
  const [template, setTemplate] = useState<TemplateCard | null>(null);
  const chosen = template?.type === type ? template : null;
  const templateId = chosen?.id ?? '';
  const [url, setUrl] = useState('');
  const [first, setFirst] = useState<FirstSession>(freshSession);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      if (startWithWebinarAi) {
        setStep('details');
        setWay('ai');
      } else {
        setStep('way');
        setWay(null);
      }
      setType(initialType ?? 'website');
      setPicking(initialType === null);
      setName('');
      setStart('blank');
      setTemplate(null);
      setUrl('');
      setFirst(freshSession());
      setError(null);
    }
  }
  const webinar = type === 'webinar';
  const pages = STARTS_FROM_PAGES(type);
  const fromTemplates = STARTS_FROM_TEMPLATES(type);
  const templates = useToolQuery('sites.templates.list', open && step === 'details' && fromTemplates ? { type } : null);
  const videos = useToolQuery('memberships.videos.list', open && webinar && first.mode === 'recording' ? {} : null);
  const ready = (videos.data?.videos ?? []).filter((v) => v.status === 'ready' && v.deletedAt === null);
  const choices = templates.data?.templates ?? [];
  const startKind: StartKind = pages ? start : fromTemplates && start === 'template' ? 'template' : 'blank';
  const session = webinar ? sessionOf(first) : null;
  const filled = name.trim() !== '' && (startKind !== 'template' || templateId !== '') && ((startKind !== 'import' && startKind !== 'share') || url.trim() !== '') && (!webinar || session !== null);

  const next = () => {
    if (way === 'ai' && !webinar) {
      onBrief();
      return;
    }
    if (way !== null) setStep('details');
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!filled) return;
    setBusy(true);
    setError(null);
    const made = creation(type, name.trim(), startKind, chosen, url.trim());
    const { tool, input } = webinar && session ? { tool: 'sites.webinars.create', input: { name: name.trim(), sessions: [session] } } : made;
    try {
      const { data } = await api.changeNamed<Project>(tool, input);
      api.cache.invalidate(...PROJECT_READS);
      const id = madeId(data);
      onClose();
      const editor = opensInEditor(type) || (webinar && way === 'ai');
      if (id) void navigate({ to: editor ? '/s/$subAccountId/sites/$projectId/editor' : '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: id } });
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };

  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  const sessionError = fieldError('sessions') ?? fieldError('sessions.0') ?? fieldError('sessions.0.startsAt') ?? fieldError('sessions.0.recurrence') ?? fieldError('sessions.0.recordingVideoId');
  const general = error && !fieldError('name') && !fieldError('start') && !fieldError('start.id') && !fieldError('type') && !sessionError ? error : null;
  const typeOptions: ChoiceCardOption[] = PROJECT_TYPES.map((option) => ({ value: option, icon: TYPE_ICONS[option], title: t(typeKey(option)) }));
  const chosenType = typeOptions.find((option) => option.value === type);
  const title = initialType === null && step === 'way' ? t('sites.create.title') : t(`sites.create.new.${step === 'way' ? (initialType ?? type) : type}` as MessageKey);
  const kindOfWay = initialType ?? 'website';

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} className="sm:max-w-200" data-testid="create-project-dialog">
        {step === 'way' ? (
          <div className="flex flex-col gap-4">
            <CreateWays value={way} onValueChange={setWay} subAccountId={subAccountId} />
            <CreateFooter onCancel={onClose} action={way === 'ai' && kindOfWay !== 'webinar' ? t('sites.create.toStudio') : t('create.next')} disabled={way === null} onAction={next} testId="create-project-next" />
          </div>
        ) : (
          <form className="flex flex-col gap-4" onSubmit={(e) => void submit(e)}>
            {general ? <Notice tone="danger" title={t('sites.create.refused')} description={general.message} /> : null}
            {way === 'manual' && !picking && chosenType ? (
              <FieldRow label={t('sites.create.type')} error={fieldError('type')}>
                <ChosenType option={chosenType} change={t('sites.create.changeType')} onChange={() => setPicking(true)} />
              </FieldRow>
            ) : way === 'manual' ? (
              <FieldRow label={t('sites.create.type')} error={fieldError('type')}>
                <ChoiceCards
                  label={t('sites.create.type')}
                  options={typeOptions}
                  value={type}
                  itemTestId={(value) => `create-type-${value}`}
                  className="lg:grid-cols-4"
                  onValueChange={(value) => {
                    const option = value as ProjectType;
                    setType(option);
                    setTemplate(null);
                    if (!STARTS_FROM_PAGES(option) && start !== 'template') setStart('blank');
                  }}
                />
              </FieldRow>
            ) : null}
            <FieldRow label={t('sites.create.name')} htmlFor="create-project-name" error={fieldError('name')}>
              <Input id="create-project-name" autoFocus readOnly={busy} value={name} onChange={(e) => setName(e.target.value)} data-testid="create-project-name" />
            </FieldRow>
            {webinar ? <WebinarSession value={first} onChange={setFirst} videos={ready} loadingVideos={videos.data === undefined && first.mode === 'recording'} error={sessionError} /> : null}
            {!webinar && (pages || (fromTemplates && choices.length > 0)) ? (
              <FieldRow label={t('sites.create.start')} htmlFor="create-project-start" error={fieldError('start')}>
                <Select value={startKind} onValueChange={(value) => setStart(value as StartKind)}>
                  <SelectTrigger id="create-project-start" data-testid="create-project-start">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="blank">{t('sites.create.blank')}</SelectItem>
                    {choices.length > 0 ? <SelectItem value="template">{t('sites.create.template')}</SelectItem> : null}
                    {pages ? <SelectItem value="import">{t('sites.create.import')}</SelectItem> : null}
                    {pages ? <SelectItem value="share">{t('sites.create.share')}</SelectItem> : null}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            {startKind === 'template' ? (
              <FieldRow label={t('sites.create.templateName')} htmlFor="create-project-template" error={fieldError('start.templateId') ?? fieldError('start.id')}>
                <TemplateField id="create-project-template" type={type} value={template} onChange={(card) => setTemplate(card)} placeholder={t('sites.create.chooseTemplate')} testId="create-project-template" />
              </FieldRow>
            ) : null}
            {pages && start === 'import' ? (
              <FieldRow label={t('sites.create.importUrl')} htmlFor="create-project-url" error={fieldError('start.url')}>
                <Input id="create-project-url" type="url" inputMode="url" readOnly={busy} value={url} onChange={(e) => setUrl(e.target.value)} placeholder={t('sites.create.importPlaceholder')} />
              </FieldRow>
            ) : null}
            {startKind === 'share' ? (
              <FieldRow label={t('sites.create.shareLink')} htmlFor="create-project-share" error={fieldError('shareToken')}>
                <Input id="create-project-share" readOnly={busy} value={url} onChange={(e) => setUrl(e.target.value)} data-testid="create-project-share" />
              </FieldRow>
            ) : null}
            <CreateFooter onBack={() => setStep('way')} onCancel={onClose} action={webinar && way === 'ai' ? t('sites.create.submitAi') : t('sites.create.submit')} disabled={!filled} busy={busy} testId="create-project-submit" />
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}

function ChosenType({ option, change, onChange }: { option: ChoiceCardOption; change: string; onChange: () => void }) {
  return (
    <div className="flex min-h-control items-center gap-3 rounded-md border border-accent bg-accent-soft px-3 py-2" data-testid="create-type-chosen">
      <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-chip text-text-secondary">
        <Icon icon={option.icon} size="sm" />
      </span>
      <span id="create-type-chosen-name" className="min-w-0 flex-1 truncate text-body-medium text-text">
        {option.title}
      </span>
      <Button type="button" size="sm" variant="ghost" onClick={onChange} aria-describedby="create-type-chosen-name" data-testid="create-type-change">
        {change}
      </Button>
    </div>
  );
}

function WebinarSession({ value, onChange, videos, loadingVideos, error }: { value: FirstSession; onChange: (next: FirstSession) => void; videos: readonly { id: string; name: string }[]; loadingVideos: boolean; error: string | null }) {
  const { t, prefs } = useApp();
  const set = (patch: Partial<FirstSession>) => onChange({ ...value, ...patch });
  return (
    <fieldset className="flex flex-col gap-4 rounded-lg border border-border p-4" data-testid="create-webinar-session">
      <legend className="px-1 text-body-medium text-text">{t('sites.create.session')}</legend>
      <div className="grid gap-4 sm:grid-cols-2">
        <FieldRow label={t('sites.create.session.how')} htmlFor="create-webinar-mode">
          <Select value={value.mode} onValueChange={(mode) => set({ mode: mode as Session['mode'] })}>
            <SelectTrigger id="create-webinar-mode" data-testid="create-webinar-mode">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="live">{t('sites.create.session.live')}</SelectItem>
              <SelectItem value="recording">{t('sites.create.session.recording')}</SelectItem>
            </SelectContent>
          </Select>
        </FieldRow>
        <FieldRow label={t('sites.create.session.minutes')} htmlFor="create-webinar-minutes">
          <Input id="create-webinar-minutes" type="number" min={5} step={5} value={value.minutes} onChange={(e) => set({ minutes: e.target.value })} data-testid="create-webinar-minutes" />
        </FieldRow>
      </div>
      {value.mode === 'recording' ? (
        <FieldRow label={t('sites.create.session.video')} htmlFor="create-webinar-video">
          <Select value={value.videoId} onValueChange={(videoId) => set({ videoId })} disabled={videos.length === 0}>
            <SelectTrigger id="create-webinar-video" data-testid="create-webinar-video">
              <SelectValue placeholder={t('sites.create.session.chooseVideo')} />
            </SelectTrigger>
            <SelectContent>
              {videos.map((v) => (
                <SelectItem key={v.id} value={v.id}>
                  {v.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {!loadingVideos && videos.length === 0 ? <p className="pt-1 text-small text-text-muted">{t('sites.create.session.noVideos')}</p> : null}
        </FieldRow>
      ) : null}
      <FieldRow label={t('sites.create.session.when')} htmlFor="create-webinar-when" error={error}>
        <Select value={value.when} onValueChange={(when) => set({ when: when as FirstSession['when'] })}>
          <SelectTrigger id="create-webinar-when" data-testid="create-webinar-when">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="once">{t('sites.create.session.once')}</SelectItem>
            <SelectItem value="repeats">{t('sites.create.session.repeats')}</SelectItem>
          </SelectContent>
        </Select>
      </FieldRow>
      {value.when === 'once' ? (
        <FieldRow label={t('sites.create.session.startsAt')} htmlFor="create-webinar-starts">
          <DateTimeInput id="create-webinar-starts" zone={prefs.timeZone} value={value.startsAt} onChange={(startsAt) => set({ startsAt })} data-testid="create-webinar-starts" />
        </FieldRow>
      ) : (
        <RepeatEditor fromToday idPrefix="create-webinar-repeat" value={value.repeat} fallback={value.repeat} onChange={(repeat) => (repeat ? set({ repeat }) : undefined)} />
      )}
    </fieldset>
  );
}
