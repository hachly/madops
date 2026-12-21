// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Tabs, TabsContent, TabsList, TabsTrigger, cn } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ChevronDown, LayoutTemplate, Sparkles } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { AiBox } from '../../shared/ai-box.tsx';
import { TemplateBrowser } from '../../shared/templates/template-library.tsx';
import { useOpenAssistant } from '../../shell/assistant-panel.tsx';
import { PROJECT_READS, TYPE_ICONS, typeKey } from '../common.tsx';
import { creation, madeId } from '../projects/create-dialog.tsx';
import { Bar, GenerationsStrip, Stopped, useEvery } from '../projects/generations.tsx';
import { STUDIO_TYPES, type StudioSearch, type StudioType } from '../search.ts';
import { opensInEditor, type Project } from '../types.ts';
import { clearCarried, peekCarried } from './handoff.ts';

const MAIN_TYPES: readonly StudioType[] = ['website', 'funnel', 'form', 'survey', 'quiz'];
const MORE_TYPES: readonly StudioType[] = STUDIO_TYPES.filter((type) => !MAIN_TYPES.includes(type));

type DraftType = ToolInput<'sites.projects.generate'>['type'];
type FormType = 'form' | 'survey' | 'quiz';
const DRAFT_TYPES: readonly DraftType[] = ['website', 'funnel', 'store', 'blog'];
const draftTypeOf = (type: StudioType): DraftType | undefined => DRAFT_TYPES.find((x) => x === type);
const FORM_CREATORS = { form: 'sites.forms.create', survey: 'sites.surveys.create', quiz: 'sites.quizzes.create' } as const;
const formTypeOf = (type: StudioType): FormType | undefined => (type === 'form' || type === 'survey' || type === 'quiz' ? type : undefined);

function nameFrom(description: string, fallback: string): string {
  const first = description.trim().split(/[.!?:;\n]/)[0]?.trim() ?? '';
  const words = first.split(/\s+/).filter(Boolean).slice(0, 8).join(' ');
  return (words.length > 60 ? `${words.slice(0, 59)}…` : words) || fallback;
}

export function StudioScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="sites" />;
  return <Studio key={subAccountId} subAccountId={subAccountId} />;
}

export function Studio({ subAccountId, embedded = false }: { subAccountId: string; embedded?: boolean }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: StudioSearch = useSearch({ strict: false });
  const [type, setType] = useState<StudioType>(STUDIO_TYPES.some((kind) => kind === search.type) && search.type ? search.type : 'website');
  const [how, setHow] = useState<'describe' | 'template'>('describe');
  const [prompt, setPrompt] = useState(peekCarried);
  useEffect(() => clearCarried(), []);
  const [waiting, setWaiting] = useState<string | null>(null);


  const open = useCallback(
    (projectId: string, made: StudioType, run?: string) =>
      opensInEditor(made)
        ? navigate({ to: '/s/$subAccountId/sites/$projectId/editor', params: { subAccountId, projectId }, search: run ? { run } : {} })
        : navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId } }),
    [navigate, subAccountId],
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="ai-studio" data-type={type}>
      {embedded ? null : <PageHeader title={t('sites.studio.title')} />}
      <div className="mx-auto flex w-full max-w-3xl flex-col gap-6 px-4 pt-4 pb-10 md:px-6">
        <TypeChips type={type} onChange={setType} />
        <Tabs value={how} onValueChange={(next) => setHow(next === 'template' ? 'template' : 'describe')}>
          <TabsList aria-label={t('sites.studio.how')}>
            <TabsTrigger value="describe" data-testid="studio-describe-tab">
              <Icon icon={Sparkles} size="sm" />
              {t('sites.studio.describe')}
            </TabsTrigger>
            <TabsTrigger value="template" data-testid="studio-template-tab">
              <Icon icon={LayoutTemplate} size="sm" />
              {t('sites.studio.template')}
            </TabsTrigger>
          </TabsList>
          <TabsContent value="describe" className="pt-4">
            <Describe type={type} subAccountId={subAccountId} open={open} prompt={prompt} setPrompt={setPrompt} waiting={waiting} setWaiting={setWaiting} />
          </TabsContent>
          <TabsContent value="template" className="pt-4">
            <Templates type={type} open={open} onDescribe={() => setHow('describe')} />
          </TabsContent>
        </Tabs>
        {embedded ? null : <GenerationsStrip heading={t('sites.studio.recent')} className="" onOpen={(projectId, made) => void open(projectId, made)} />}
      </div>
    </div>
  );
}

function TypeChips({ type, onChange }: { type: StudioType; onChange: (type: StudioType) => void }) {
  const { t } = useApp();
  const chip = (option: StudioType) => (
    <button
      key={option}
      type="button"
      role="radio"
      aria-checked={type === option}
      onClick={() => onChange(option)}
      data-testid={`studio-type-${option}`}
      className={cn(
        'inline-flex h-control items-center gap-1.5 rounded-full border px-3 text-body-medium transition-colors',
        type === option ? 'border-accent-border bg-accent-soft text-text-accent' : 'border-border bg-surface text-text hover:bg-hover',
      )}
    >
      <Icon icon={TYPE_ICONS[option]} size="sm" />
      {t(typeKey(option))}
    </button>
  );
  return (
    <div className="flex flex-col gap-2">
      <p className="text-body-medium text-text" id="studio-type-label">
        {t('sites.studio.what')}
      </p>
      <div className="flex flex-wrap items-center gap-2" role="radiogroup" aria-labelledby="studio-type-label">
        {MAIN_TYPES.map(chip)}
        {MORE_TYPES.includes(type) ? chip(type) : null}
        <Menu>
          <MenuTrigger asChild>
            <Button variant="ghost" size="sm" data-testid="studio-type-more">
              {t('sites.studio.more')}
              <Icon icon={ChevronDown} size="xs" />
            </Button>
          </MenuTrigger>
          <MenuContent>
            {MORE_TYPES.map((option) => (
              <MenuItem key={option} onSelect={() => onChange(option)} data-testid={`studio-type-${option}-more`}>
                <Icon icon={TYPE_ICONS[option]} size="sm" />
                {t(typeKey(option))}
              </MenuItem>
            ))}
          </MenuContent>
        </Menu>
      </div>
    </div>
  );
}

function Describe({
  type,
  subAccountId,
  open,
  prompt,
  setPrompt,
  waiting,
  setWaiting,
}: {
  type: StudioType;
  subAccountId: string;
  open: (projectId: string, made: StudioType, run?: string) => Promise<void>;
  prompt: string;
  setPrompt: (words: string) => void;
  waiting: string | null;
  setWaiting: (id: string | null) => void;
}) {
  const { t, format } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const openAssistant = useOpenAssistant();
  const [calendarId, setCalendarId] = useState('');
  const [cost, setCost] = useState<{ amountMicros: number; currency: string } | null>(null);
  const [costing, setCosting] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [planning, setPlanning] = useState<DraftType | null>(null);
  const draftType = draftTypeOf(type);
  const formType = formTypeOf(type);
  const words = prompt.trim();

  const calendars = (useToolQuery('calendars.list', draftType ? {} : null).data?.calendars ?? []).filter((c) => c.link.includes('/book/'));

  const asked = useRef(0);
  useEffect(() => {
    setCost(null);
    const ask = ++asked.current;
    if (!draftType || words === '') {
      setCosting(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setCosting(true);
      api.call('sites.projects.generate', { type: draftType, prompt: words, ...(calendarId ? { calendarId } : {}) }).then(
        (out) => {
          if (ask !== asked.current) return;
          setCost(out.cost);
          setError(null);
        },
        (caught: unknown) => {
          if (ask === asked.current) setError(errorOf(caught));
        },
      ).finally(() => {
        if (ask === asked.current) setCosting(false);
      });
    }, 700);
    return () => window.clearTimeout(timer);
  }, [api, draftType, words, calendarId]);

  const ready = words !== '' && !busy && (formType !== undefined || (cost !== null && !costing));

  const start = async () => {
    if (!ready) return;
    setBusy(true);
    setError(null);
    try {
      if (formType) {
        const name = nameFrom(words, t('sites.studio.untitled', { type: t(typeKey(formType)) }));
        const { data } = await api.change(FORM_CREATORS[formType], { name, fields: [] });
        api.cache.invalidate(...PROJECT_READS);
        await navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: data.projectId } });
        openAssistant?.({ prompt: t('sites.studio.formAsk', { type: t(typeKey(formType)).toLowerCase(), description: words }), about: [{ kind: data.kind, id: data.id, label: name }] });
        return;
      }
      if (!draftType) return;
      const made = draftType;
      setPlanning(made);
      const { data } = await api.change('sites.projects.generate', { type: made, prompt: words, ...(calendarId ? { calendarId } : {}), confirm: true, background: true });
      api.cache.invalidate(...PROJECT_READS, 'sites.generations.list');
      const projectId = data.project?.id ?? data.generation?.projectId ?? null;
      if (projectId) return void (await open(projectId, made, data.generation?.id));
      if (data.generation) setWaiting(data.generation.id);
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
      setPlanning(null);
    }
  };

  if (waiting !== null) return <DraftStarting id={waiting} open={open} onDiscarded={() => setWaiting(null)} />;
  if (planning !== null) return <Planning type={planning} />;

  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault();
        void start();
      }}
    >
      {error ? <Notice tone="danger" title={t('sites.studio.refused')} description={error.message} data-testid="studio-error" /> : null}
      <AiBox
        id="studio-prompt"
        value={prompt}
        onValueChange={setPrompt}
        disabled={busy}
        autoFocus
        maxLength={4000}
        placeholder={t(`sites.studio.hint.${type}` as MessageKey)}
        inputTestId="studio-prompt"
        testId="studio"
      />
      {draftType && calendars.length > 1 ? (
        <FieldRow label={t('sites.create.calendar')} htmlFor="studio-calendar">
          <Select value={calendarId || 'auto'} onValueChange={(value) => setCalendarId(value === 'auto' ? '' : value)}>
            <SelectTrigger id="studio-calendar" className="sm:w-80" data-testid="studio-calendar">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="auto">{t('sites.create.calendarAuto')}</SelectItem>
              {calendars.map((c) => (
                <SelectItem key={c.id} value={c.id}>
                  {t('sites.create.calendarChoice', { name: c.name, minutes: c.durationMinutes })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
      <div className="flex flex-wrap items-center justify-end gap-3">
        {!formType && (cost || words !== '') ? (
          <p className="min-w-0 flex-1 text-small text-text-muted" data-testid="studio-cost">
            {cost ? t('sites.studio.cost', { cost: format.micros(cost.amountMicros, cost.currency) }) : t('sites.studio.costing')}
          </p>
        ) : null}
        <Button variant="primary" type="submit" disabled={!ready} data-testid="studio-start">
          <Icon icon={Sparkles} size="sm" />
          {t('sites.studio.start')}
        </Button>
      </div>
    </form>
  );
}

function Planning({ type }: { type: DraftType }) {
  const { t } = useApp();
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const began = Date.now();
    const timer = window.setInterval(() => setSeconds(Math.floor((Date.now() - began) / 1000)), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4" data-testid="studio-planning">
      <p className="text-body-medium text-text">{t('sites.studio.planning', { type: t(typeKey(type)).toLowerCase() })}</p>
      <Skeleton className="h-progress w-full" />
      <p className="text-small text-text-muted" data-testid="studio-planning-time">
        {t('sites.studio.planningFor', { seconds })}
      </p>
    </div>
  );
}

function DraftStarting({ id, open, onDiscarded }: { id: string; open: (projectId: string, made: StudioType, run?: string) => Promise<void>; onDiscarded: () => void }) {
  const { t } = useApp();
  const query = useToolQuery('sites.generations.get', { id });
  const g = query.data;
  useEvery(g === undefined || (g.status === 'running' && g.projectId === null), query.refresh);
  const projectId = g && g.status !== 'failed' && g.status !== 'discarded' ? g.projectId : null;
  const made = g?.type;
  useEffect(() => {
    if (projectId !== null && made !== undefined) void open(projectId, made, id);
  }, [projectId, made, open]);
  const discarded = g?.status === 'discarded';
  useEffect(() => {
    if (discarded) onDiscarded();
  }, [discarded, onDiscarded]);
  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4" data-testid="studio-planning" data-status={g?.status ?? 'running'}>
      <p className="text-body-medium text-text">{g && g.status === 'running' ? `${g.doing}…` : t('sites.generation.planning')}</p>
      {g ? <Bar g={g} /> : <Skeleton className="h-progress w-full" />}
      {g?.status === 'failed' ? <Stopped g={g} /> : null}
    </div>
  );
}

function Templates({ type, open, onDescribe }: { type: StudioType; open: (projectId: string, made: StudioType) => Promise<void>; onDescribe: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const [error, setError] = useState<ToolCallError | null>(null);
  const making = useRef(false);
  const pick = async (card: TemplateCard) => {
    if (making.current) return;
    making.current = true;
    setError(null);
    const { tool, input } = creation(type, card.name, 'template', card, '');
    try {
      const { data } = await api.changeNamed<Project>(tool, input);
      api.cache.invalidate(...PROJECT_READS);
      const id = madeId(data);
      if (id) await open(id, type);
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      making.current = false;
    }
  };
  return (
    <div className="flex flex-col gap-3" data-testid="studio-templates">
      {error ? <Notice tone="danger" title={t('sites.studio.refused')} description={error.message} /> : null}
      <TemplateBrowser
        type={type}
        onChoose={(card) => void pick(card)}
        testPrefix="studio-template"
        emptyAction={
          <Button variant="secondary" onClick={onDescribe} data-testid="studio-templates-describe">
            <Icon icon={Sparkles} size="sm" />
            {t('sites.studio.describe')}
          </Button>
        }
      />
    </div>
  );
}
