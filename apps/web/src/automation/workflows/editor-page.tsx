// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  EmptyState,
  Icon,
  Label,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Notice,
  Skeleton,
  Switch,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
} from '@mados/ui';
import { Link, useBlocker, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, ChevronDown, FlaskConical, History, Redo2, Undo2, Workflow as WorkflowIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { track } from '../../api/analytics.ts';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { useAttentionFix } from '../../shell/attention.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { WorkflowSearch } from '../search.ts';
import { WorkflowCanvas, type CanvasActions, type StatsPeriod } from './canvas.tsx';
import { useCanvasCommands } from './canvas-menu.tsx';
import { branchOf, insertBefore, insertSteps, placeKey, removeBranch, removeStep, removeTrigger, replaceStep, replaceTrigger, takenKeys, type Place } from './graph.ts';
import { deleteQuestion, stepNames, stepsGoneWith, useConfirm, type Question } from './confirm.tsx';
import { problemWords, withStepNames } from './forms/preset-problems.ts';
import { EnrollmentsTab, LogsTab, VersionsSheet } from './history.tsx';
import { NotesPanel, type NotesChange } from './notes.tsx';
import { ActionPicker, TriggerPicker, type TriggerPick } from './picker-panel.tsx';
import { SettingsTab } from './settings-tab.tsx';
import { TestPanel } from './test-panel.tsx';
import { StepPanel, TriggerPanel } from './step-panel.tsx';
import { stepNeeds, triggerNeeds } from './needs.ts';
import { STEP_CHOICES, STEP_KINDS, kindWords, nameOf, newKey, stepsOf, type StepChoice } from './steps.ts';
import { ASKED_MOST, askedKinds, useTriggerKinds } from './trigger-kinds.ts';
import { diff, useDraft, type Check, type Draft } from './use-draft.ts';
import { STATUS_TONE, type Trigger, type Workflow, type WorkflowNotes } from './types.ts';

const errorOf = (caught: unknown) => (caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));

const TAB = 'outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus';

export function WorkflowScreen() {
  const { workflowId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !workflowId) return <ModulePage module="automation" />;
  return <WorkflowLoader key={workflowId} id={workflowId} />;
}

function WorkflowLoader({ id }: { id: string }) {
  const { t } = useApp();
  const { allowed, failed } = useAllowed(['workflows.update']);
  const query = useToolQuery('workflows.get', { id });
  const [first, setFirst] = useState<Workflow | null>(null);
  if (!first && query.data) setFirst(query.data);
  if (query.error && !first) {
    return (
      <div className="p-6">
        <Notice
          tone="danger"
          title={t('automation.editor.readError')}
          description={query.error.message}
          action={
            <Button size="sm" onClick={() => void query.refresh()}>
              {t('records.retry')}
            </Button>
          }
        />
      </div>
    );
  }
  if (!first) {
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-96 w-full" />
      </div>
    );
  }
  const access = failed ? 'unknown' : !allowed ? 'pending' : allowed.has('workflows.update') ? 'granted' : 'denied';
  return <Editor initial={first} access={access} />;
}

function stepOfFix(url: string | null, workflowId: string): string | null {
  if (!url) return null;
  const at = new URL(url, window.location.origin);
  return at.pathname.endsWith(`/workflows/${workflowId}`) ? at.searchParams.get('step') : null;
}

const CLEARED_BY_PUBLISH = new Set(['workflow-task-no-owner', 'workflow-step-stopped', 'workflow-right-lost']);

type AttentionItem = ToolOutput<'needs-attention.list'>['items'][number];
const shownAs = (item: AttentionItem) => `${item.id}@${item.createdAt}`;

function WorkflowAttention({ items, onStep, onPublish }: { items: readonly AttentionItem[]; onStep: (stepId: string) => void; onPublish: () => void }) {
  const { busy, fix } = useAttentionFix();
  if (items.length === 0) return null;
  return (
    <div className="flex flex-col gap-2 border-b border-border px-4 py-2" data-testid="workflow-attention">
      {items.map((item) => {
        const stepId = item.about ? stepOfFix(item.fix.url, item.about.id) : null;
        const run = stepId ? () => onStep(stepId) : item.fix.tool === 'workflows.publish' ? onPublish : item.fix.tool ? () => void fix(item) : null;
        const action = run ? (
          <Button size="sm" variant="secondary" disabled={busy === item.id} onClick={run}>
            {item.fix.label}
          </Button>
        ) : undefined;
        return <Notice key={item.id} tone="warning" title={item.title} description={item.detail} action={action} data-kind={item.kind} />;
      })}
    </div>
  );
}

const SAVE_WORDS: Readonly<Record<Draft['state'], MessageKey>> = {
  saved: 'automation.save.saved',
  saving: 'automation.save.saving',
  held: 'automation.save.held',
  refused: 'automation.panel.notSaved',
  offline: 'automation.save.offline',
};

function SaveStatus({ draft }: { draft: Draft }) {
  const { t } = useApp();
  const failed = draft.state === 'refused' || draft.state === 'offline';
  return (
    <span role="status" aria-live="polite" data-testid="save-status" data-state={draft.state} className={failed ? 'text-caption text-danger' : 'text-caption text-text-muted'}>
      {t(SAVE_WORDS[draft.state])}
    </span>
  );
}

function Editor({ initial, access }: { initial: Workflow; access: CanvasActions['editAccess'] }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const draft = useDraft(initial);
  const { workflow, definition } = draft;
  const { subAccountId, accountScope } = api;
  const leaving = () => {
    draft.flush();
    return draft.unsaved();
  };
  const blocker = useBlocker({ shouldBlockFn: ({ current, next }) => current.pathname !== next.pathname && leaving(), enableBeforeUnload: leaving, withResolver: true });
  const kinds = useTriggerKinds(definition.triggers.map((tr) => tr.kind));
  const stepFields = useToolQuery('workflows.steps.list', { kinds: STEP_KINDS });
  const asked = askedKinds(definition.triggers.map((tr) => tr.kind)).join(' ');
  const required = t('shared.questions.answerRequired');
  const needs = useMemo<Check>(() => {
    const fields = new Map((stepFields.data?.steps ?? []).map((s) => [s.kind, s.fields]));
    const stepsRead = stepFields.data !== undefined || stepFields.error !== null;
    const full = new Set(asked.split(' '));
    return (item, part) => {
      const kind = String(item['kind']);
      if (part === 'step') return stepsRead ? stepNeeds(fields.get(kind), item, required) : null;
      const spec = kinds.find((k) => k.kind === kind);
      if (spec && spec.module !== '') return triggerNeeds(spec, item['options'] as Readonly<Record<string, unknown>> | undefined, required);
      return spec && (full.has(kind) || full.size < ASKED_MOST) ? null : [];
    };
  }, [stepFields.data, stepFields.error, kinds, asked, required]);
  const { setCheck } = draft;
  useEffect(() => setCheck(needs), [setCheck, needs]);
  const validation = useToolQuery('workflows.validate', { id: workflow.id });
  const search: WorkflowSearch = useSearch({ strict: false });
  const navigate = useNavigate();
  const linkedStep = (search.tab ?? 'builder') === 'builder' && search.step && definition.steps.some((s) => s.id === search.step) ? search.step : null;
  const [selected, setSelected] = useState<string | null>(linkedStep);
  const [picked, setSelection] = useState<ReadonlySet<string>>(() => new Set());
  const selection = useMemo(() => new Set([...picked].filter((id) => definition.steps.some((s) => s.id === id))), [picked, definition.steps]);
  const tab = search.tab ?? 'builder';
  const setTab = (next: string) => {
    const to = (['builder', 'settings', 'history', 'logs'] as const).find((x) => x === next);
    if (!to || to === tab) return;
    const search = { tab: to };
    if (accountScope) void navigate({ to: '/agency/workflows/$workflowId', params: { workflowId: workflow.id }, search });
    else void navigate({ to: '/s/$subAccountId/automation/workflows/$workflowId', params: { subAccountId, workflowId: workflow.id }, search });
  };
  const [statsOn, setStatsOn] = useState(false);
  const [statsPeriod, setStatsPeriod] = useState<StatsPeriod>('30');
  const [historyStep, setHistoryStep] = useState<string | null>(null);
  const [today] = useState(() => Date.now());
  const stats = useToolQuery(
    'workflows.stats.get',
    statsOn ? { workflowId: workflow.id, ...(statsPeriod === 'all' ? {} : { from: new Date(today - Number(statsPeriod) * 86_400_000).toISOString() }) } : null,
  );
  const [testing, setTesting] = useState(false);
  const [versions, setVersions] = useState(false);
  const [publishProblems, setPublishProblems] = useState<string[]>([]);
  const attention = useToolQuery('needs-attention.list', {});
  const [cleared, setCleared] = useState<ReadonlySet<string>>(() => new Set());
  const workflowAttention = (attention.data?.items ?? []).filter((item) => item.about?.kind === 'workflow' && item.about.id === workflow.id && !cleared.has(shownAs(item)));
  const readOnly = draft.error?.code === 'forbidden' || access === 'pending' || access === 'denied';

  const latest = useToolQuery('workflows.get', { id: workflow.id });
  const notes: WorkflowNotes = latest.data?.notes ?? workflow.notes;
  const [notesOpen, setNotesOpen] = useState(false);
  const { change } = useSettingsChange();
  const saveNotes = (input: NotesChange) =>
    void change({
      tool: 'workflows.notes.update',
      input: { workflowId: workflow.id, ...input },
      manage: false,
      done: () => t('automation.notes.saved'),
      refresh: ['workflows.get'],
    }).then((done) => (done.ok && done.entryId ? draft.remember(done.entryId) : undefined));
  const stepNotes = useMemo(() => new Map(Object.entries(notes.steps)), [notes.steps]);

  const problems = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of validation.data?.problems ?? []) {
      const id = p.stepId ?? p.triggerId;
      if (id && !map.has(id)) map.set(id, problemWords(definition, p, t));
    }
    return map;
  }, [validation.data, definition, t]);
  const unsaved = draft.held;

  const add = useCallback(
    (place: Place, choice: StepChoice) => {
      const made = stepsOf(choice, takenKeys(draft.definition), api.session.userId);
      const id = made[0]?.id;
      if (id === undefined) return;
      draft.edit((def) => insertSteps(def, place, made));
      setSelected(id);
    },
    [draft, api.session.userId],
  );

  const [picker, setPicker] = useState<{ kind: 'action'; place: Place } | { kind: 'trigger' } | null>(null);
  const open = (id: string | null) => {
    setNotesOpen(false);
    setPicker(null);
    setTesting(false);
    setSelected(id);
  };
  const [focus, setFocus] = useState<{ id: string; at: number } | null>(() => (linkedStep ? { id: linkedStep, at: 0 } : null));
  const find = (id: string) => {
    setTab('builder');
    open(id);
    setFocus({ id, at: Date.now() });
  };
  useEffect(() => {
    if (!linkedStep) return;
    setNotesOpen(false);
    setPicker(null);
    setTesting(false);
    setSelected(linkedStep);
    setFocus({ id: linkedStep, at: Date.now() });
  }, [linkedStep]);
  const openTest = () => {
    setTab('builder');
    setSelected(null);
    setPicker(null);
    setNotesOpen(false);
    setTesting((on) => !on);
  };
  const pick = (place: Place) => {
    setTesting(false);
    setNotesOpen(false);
    setSelected(null);
    setPicker({ kind: 'action', place });
  };
  const addTrigger = () => {
    setTesting(false);
    setNotesOpen(false);
    setSelected(null);
    setPicker({ kind: 'trigger' });
  };
  const chooseTrigger = (chosen: TriggerPick) => {
    const id = newKey('trigger', takenKeys(draft.definition));
    const start = draft.definition.triggers[0]?.start ?? draft.definition.steps[0]?.id ?? null;
    const made: Trigger = { id, kind: chosen.kind, options: chosen.options, filter: null, start };
    draft.edit((def) => ({ ...def, triggers: [...def.triggers, made] }));
    open(id);
  };

  const confirm = useConfirm();
  const commands = useCanvasCommands({
    draft,
    notes,
    saveNotes,
    selection,
    select: setSelection,
    open,
    openId: selected,
    readOnly,
    ask: confirm.ask,
  });

  const actions: CanvasActions = {
    editAccess: access,
    add,
    pick,
    focus,
    errors: (validation.data?.problems ?? []).map((p) => {
      const id = p.stepId ?? p.triggerId ?? null;
      const at = definition.steps.find((s) => s.id === id);
      const where = at ? at.name || t(kindWords(at)) : id && definition.triggers.some((tr) => tr.id === id) ? t('automation.editor.trigger') : t('automation.editor.settings');
      return { id, where, message: problemWords(definition, p, t) };
    }),
    find,
    copyTrigger: (id) => {
      const from = draft.definition.triggers.find((tr) => tr.id === id);
      if (!from || readOnly) return;
      const copy: Trigger = { ...structuredClone(from), id: newKey('trigger', takenKeys(draft.definition)) };
      draft.edit((def) => ({ ...def, triggers: [...def.triggers.flatMap((tr) => (tr.id === id ? [tr, copy] : [tr]))] }));
      open(copy.id);
    },
    deleteTrigger: (id) => {
      if (readOnly) return;
      draft.edit((def) => removeTrigger(def, id));
      if (selected === id) setSelected(null);
    },
    selection,
    select: setSelection,
    commands,
    addTrigger,
    openStep: open,
    openTrigger: open,
    selected,
    problems,
    unsaved,
    triggerKinds: kinds,
    readOnly,
    stats: {
      on: statsOn,
      period: statsPeriod,
      toggle: () => setStatsOn((on) => !on),
      setPeriod: setStatsPeriod,
      loaded: stats.data !== undefined,
      steps: new Map((stats.data?.steps ?? []).map((s) => [s.stepId, s])),
      triggers: new Map((stats.data?.triggers ?? []).map((tr) => [tr.id, tr.enrolled])),
      openStep: (stepId) => {
        setHistoryStep(stepId);
        setTab('history');
      },
    },
    notes: {
      steps: stepNotes,
      sticky: notes.sticky,
      all: notes,
      open: notesOpen,
      toggle: () => {
        setSelected(null);
        setPicker(null);
        setTesting(false);
        setNotesOpen((on) => !on);
      },
    },
  };

  const lifecycle = async (tool: string, done: MessageKey) => {
    setPublishProblems([]);
    if (tool === 'workflows.unpublish' && !(await confirm.ask(unpublishQuestion()))) return;
    if (tool === 'workflows.drafts.discard' && !(await confirm.ask(await discardQuestion()))) return;
    try {
      const { data, entryId } = await api.changeNamed<Workflow | { workflow: Workflow }>(tool, { id: workflow.id });
      draft.replace('workflow' in data ? data.workflow : data, tool === 'workflows.drafts.discard');
      if (tool === 'workflows.drafts.discard' && entryId) draft.remember(entryId);
      api.cache.invalidate('workflows.versions.list', 'workflows.list', 'needs-attention.list');
      if (tool === 'workflows.publish') {
        setCleared(new Set(workflowAttention.filter((item) => CLEARED_BY_PUBLISH.has(item.kind)).map(shownAs)));
        track('workflow.published', { from: 'editor' });
      }
      toast({ message: t(done) });
    } catch (caught) {
      const error = errorOf(caught);
      if (tool === 'workflows.publish' && error.code === 'invalid_input' && error.body.fields?.length) setPublishProblems(error.body.fields.map((f) => problemWords(definition, f, t)));
      else toast({ message: error.message, tone: 'danger' });
    }
  };

  const active = workflow.counts.active;
  const reload = async () => {
    if (draft.unsaved() && !(await confirm.ask({ title: t('automation.confirm.reload.title'), description: t('automation.confirm.reload.description'), confirm: t('automation.editor.reload') }))) return;
    await draft.reload();
  };
  const andUnsaved = (said: string) => (draft.unsaved() ? `${said} ${t('automation.confirm.unsavedGo')}` : said);
  const unpublishQuestion = (): Question => ({
    title: t('automation.confirm.unpublish.title', { name: workflow.name }),
    ...(active > 0 ? { description: t('automation.confirm.unpublish.active', { count: active, number: format.number(active) }) } : {}),
    confirm: t('automation.editor.unpublish'),
  });
  const discardQuestion = async (): Promise<Question> => {
    const live = workflow.liveVersion === null ? null : await api.call('workflows.versions.get', { workflowId: workflow.id, number: workflow.liveVersion }).catch(() => null);
    const changed = live ? diff(live.definition, definition) : null;
    const ids = changed ? [...(changed.steps ?? []).map((s) => s.id), ...(changed.triggers ?? []).map((tr) => tr.id)] : [];
    const removed = (changed?.removeSteps?.length ?? 0) + (changed?.removeTriggers?.length ?? 0);
    const count = ids.length + removed;
    return {
      title: t('automation.confirm.discard.title'),
      description: andUnsaved(
        count === 0
          ? t('automation.confirm.discard.some', { number: workflow.liveVersion ?? 0 })
          : t('automation.confirm.discard.description', { count, number: workflow.liveVersion ?? 0, steps: ids.length > 0 ? stepNames(definition, ids, t, format.list) : t('automation.confirm.discard.deleted', { count: removed }) }),
      ),
      confirm: t('automation.editor.discard'),
    };
  };

  const [mergeWarnings, setMergeWarnings] = useState<string[]>([]);
  const publish = async (anyway = false) => {
    draft.flush();
    setMergeWarnings([]);
    if (draft.held.size > 0) {
      setPublishProblems([...draft.held.keys()].map((id) => t('automation.editor.unfinished', { name: nameOf(definition, id, t) ?? t('automation.editor.trigger') })));
      return;
    }
    if (!anyway) {
      const checked = await api.call('workflows.validate', { id: workflow.id }).catch(() => null);
      const warnings = checked?.warnings ?? [];
      if (warnings.length > 0 && checked?.problems.length === 0) {
        setMergeWarnings(warnings.map((w) => withStepNames(definition, w.message, t)));
        return;
      }
    }
    await lifecycle('workflows.publish', 'automation.editor.published');
  };

  const step = definition.steps.find((s) => s.id === selected);
  const trigger = definition.triggers.find((tr) => tr.id === selected);
  const live = workflow.status === 'published';
  const offWords = live ? t('automation.editor.draft') : t(`automation.status.${workflow.status}` as MessageKey);
  const switchName = t(live ? 'automation.editor.publishSwitch' : (`automation.editor.publishSwitch.${workflow.status}` as MessageKey));
  const changed = workflow.liveVersion !== null && workflow.hasDraftChanges;

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="workflow-editor" data-read-only={readOnly ? 'true' : undefined}>
      <header className="flex min-h-pane-header shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border px-4 py-2 md:flex-nowrap md:py-0">
        <div className="flex min-w-0 basis-full flex-wrap items-center gap-x-3 gap-y-1 md:flex-1 md:basis-auto md:flex-nowrap">
          <Button asChild size="icon-sm" variant="ghost" aria-label={t('automation.editor.back')}>
            <Link {...(accountScope ? { to: '/agency/workflows' as const } : { to: '/s/$subAccountId/automation' as const, params: { subAccountId } })}>
              <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            </Link>
          </Button>
          <h1 className="min-w-0 truncate text-title-sm text-text" data-testid="workflow-name">
            {workflow.name}
          </h1>
          <Badge tone={STATUS_TONE[workflow.status]} data-testid="workflow-status">
            {t(`automation.status.${workflow.status}` as MessageKey)}
          </Badge>
          {workflow.liveVersion !== null ? <Badge>{t('automation.editor.liveVersion', { number: workflow.liveVersion })}</Badge> : null}
          {workflow.hasDraftChanges && workflow.liveVersion !== null ? <Badge tone="warning">{t('automation.editor.draftChanges')}</Badge> : null}
          <SaveStatus draft={draft} />
        </div>
        <div className="ms-auto flex flex-wrap items-center gap-2 md:flex-nowrap">
          <Button size="sm" variant="ghost" onClick={() => setVersions(true)} data-testid="open-versions">
            <Icon icon={History} size="sm" />
            <span className="max-md:sr-only">{t('automation.editor.versions')}</span>
          </Button>
          <Button size="sm" variant="ghost" disabled={!draft.lastEntry} onClick={() => void draft.undo()} data-testid="undo-change">
            <Icon icon={Undo2} size="sm" />
            <span className="max-md:sr-only">{t('records.undo')}</span>
          </Button>
          <Button size="icon-sm" variant="ghost" disabled={!draft.canRedo} onClick={() => void draft.redo()} aria-label={t('automation.keys.redo')} data-testid="redo-change">
            <Icon icon={Redo2} size="sm" />
          </Button>
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('automation.editor.more')} data-testid="workflow-menu">
                <Icon icon={ChevronDown} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              {changed ? (
                <MenuItem disabled={readOnly} onSelect={() => void publish()}>
                  {t('automation.editor.publishChanges')}
                </MenuItem>
              ) : null}
              {workflow.status === 'published' ? <MenuItem onSelect={() => void lifecycle('workflows.pause', 'automation.editor.paused')}>{t('automation.editor.pause')}</MenuItem> : null}
              {workflow.status === 'paused' ? <MenuItem onSelect={() => void lifecycle('workflows.resume', 'automation.editor.resumed')}>{t('automation.editor.resume')}</MenuItem> : null}
              {workflow.status === 'published' || workflow.status === 'paused' ? (
                <MenuItem onSelect={() => void lifecycle('workflows.unpublish', 'automation.editor.unpublished')}>{t('automation.editor.unpublish')}</MenuItem>
              ) : null}
              {workflow.hasDraftChanges && workflow.liveVersion !== null ? (
                <MenuItem onSelect={() => void lifecycle('workflows.drafts.discard', 'automation.editor.discarded')}>{t('automation.editor.discard')}</MenuItem>
              ) : null}
              <MenuItem onSelect={() => void reload()}>{t('automation.editor.reload')}</MenuItem>
            </MenuContent>
          </Menu>
        </div>
      </header>
      {blocker.status === 'blocked' ? (
        <div className="border-b border-border px-4 py-2">
          <Notice
            tone="warning"
            title={t('automation.editor.leaveTitle')}
            description={draft.held.size > 0 ? t('automation.editor.leaveHeld', { count: draft.held.size }) : t('automation.editor.leaveSaving')}
            data-testid="leave-question"
            action={
              <div className="flex gap-2">
                <Button size="sm" variant="ghost" onClick={() => blocker.reset?.()} data-testid="leave-stay">
                  {t('automation.editor.stay')}
                </Button>
                <Button size="sm" variant="danger" onClick={() => blocker.proceed?.()} data-testid="leave-go">
                  {t('automation.editor.leave')}
                </Button>
              </div>
            }
          />
        </div>
      ) : null}
      <WorkflowAttention items={workflowAttention} onStep={find} onPublish={() => void publish()} />
      {publishProblems.length > 0 ? (
        <div className="border-b border-border px-4 py-2">
          <Notice tone="warning" title={t('automation.editor.cannotPublish')} description={publishProblems.join(' ')} data-testid="publish-problems" />
        </div>
      ) : null}
      {mergeWarnings.length > 0 ? (
        <div className="border-b border-border px-4 py-2">
          <Notice
            tone="warning"
            title={t('automation.editor.mergeWarnings')}
            description={mergeWarnings.join(' ')}
            data-testid="publish-warnings"
            action={
              <div className="flex gap-2">
                <Button size="sm" variant="ghost" onClick={() => setMergeWarnings([])}>
                  {t('shared.mergeFields.back')}
                </Button>
                <Button size="sm" variant="secondary" onClick={() => void publish(true)} data-testid="publish-anyway">
                  {t('shared.mergeFields.publishAnyway')}
                </Button>
              </div>
            }
          />
        </div>
      ) : null}
      {draft.error && !draft.error.fieldMessage('name') ? (
        <div className="border-b border-border px-4 py-2">
          <Notice
            tone="danger"
            title={t(draft.error.code === 'network' ? 'automation.save.offline' : 'automation.editor.saveError')}
            description={draft.error.message}
            data-testid="save-error"
            action={
              draft.error.code === 'invalid_input' ? undefined : draft.error.code === 'network' || draft.error.code === 'internal' ? (
                <Button size="sm" onClick={draft.retry} data-testid="save-retry">
                  {t('records.retry')}
                </Button>
              ) : (
                <Button size="sm" onClick={() => void reload()}>
                  {t('automation.editor.reload')}
                </Button>
              )
            }
          />
        </div>
      ) : null}
      <Tabs value={tab} onValueChange={setTab} className="flex min-h-0 flex-1 flex-col">
        <div className="flex flex-wrap items-end gap-x-3 gap-y-1 border-b border-border px-4">
          <TabsList aria-label={t('automation.editor.tabs')} className="border-b-0">
            <TabsTrigger value="builder" className={TAB}>{t('automation.tab.builder')}</TabsTrigger>
            <TabsTrigger value="settings" className={TAB}>{t('automation.tab.settings')}</TabsTrigger>
            <TabsTrigger value="history" className={TAB}>{t('automation.tab.history')}</TabsTrigger>
            <TabsTrigger value="logs" className={TAB}>{t('automation.tab.logs')}</TabsTrigger>
          </TabsList>
          <div className="ms-auto flex h-10 items-center gap-3">
            {!accountScope && <Button size="sm" variant={testing ? 'secondary' : 'ghost'} aria-pressed={testing} onClick={openTest} data-testid="open-test">
              <Icon icon={FlaskConical} size="sm" />
              {t('automation.editor.test')}
            </Button>}
            {changed ? (
              <Button size="sm" variant="primary" disabled={readOnly} onClick={() => void publish()} data-testid="publish-changes">
                {t('automation.editor.publishChanges')}
              </Button>
            ) : null}
            <div className="flex items-center gap-2" data-testid="publish-switch">
              <Label htmlFor="workflow-publish" className={live ? 'text-text-muted' : 'text-text'} data-testid="publish-switch-off">
                {offWords}
              </Label>
              <Switch
                id="workflow-publish"
                checked={live}
                disabled={readOnly}
                aria-label={switchName}
                onCheckedChange={(on) =>
                  void (on ? (workflow.status === 'paused' ? lifecycle('workflows.resume', 'automation.editor.resumed') : publish()) : lifecycle('workflows.unpublish', 'automation.editor.unpublished'))
                }
                data-testid="publish"
              />
              <Label htmlFor="workflow-publish" className={live ? 'text-text' : 'text-text-muted'}>
                {t('automation.editor.publish')}
              </Label>
            </div>
          </div>
        </div>
        <TabsContent value="builder" className="relative flex min-h-0 flex-1">
          <WorkflowCanvas definition={definition} actions={actions} />
          {testing ? <TestPanel workflow={workflow} definition={definition} onClose={() => setTesting(false)} /> : null}
          {step ? (
            <StepPanel
              key={step.id}
              step={step}
              definition={definition}
              workflowId={workflow.id}
              readOnly={readOnly || (draft.state === 'saving' && !workflow.draft.steps.some((s) => s.id === step.id) && !unsaved.has(step.id))}
              refusal={unsaved.get(step.id) ?? null}
              problem={problems.get(step.id) ?? null}
              onChange={(next, soon) => draft.edit((def) => replaceStep(def, next), soon ? { soon } : {})}
              onInsertBefore={(choiceId) => {
                const choice = STEP_CHOICES.find((c) => c.id === choiceId);
                const made = choice ? stepsOf(choice, takenKeys(draft.definition), api.session.userId)[0] : undefined;
                if (!made || readOnly) return null;
                draft.edit((def) => insertBefore(def, step.id, made));
                return made.id;
              }}
              onLeave={draft.flush}
              onDelete={() => {
                const gone = branchOf(definition, step.id);
                const go = () => {
                  draft.edit((def) => removeStep(def, step.id));
                  setSelected(null);
                };
                if (gone.size <= 1) go();
                else void confirm.ask(deleteQuestion(definition, gone, t, format.list)).then((yes) => (yes ? go() : undefined));
              }}
              onRemoveBranch={(branchId, change, asked) => {
                const go = () =>
                  draft.edit((def) => {
                    const removed = removeBranch(def, step.id, branchId);
                    const now = removed.steps.find((s) => s.id === step.id);
                    return change && now ? replaceStep(removed, { ...now, ...change }) : removed;
                  });
                const gone = asked ? [] : stepsGoneWith(definition, step.id, [branchId]);
                if (gone.length === 0) go();
                else void confirm.ask(deleteQuestion(definition, new Set(gone), t, format.list)).then((yes) => (yes ? go() : undefined));
              }}
              onClose={() => setSelected(null)}
              note={{ text: notes.steps[step.id] ?? null, onSave: (text) => saveNotes({ steps: { [step.id]: text } }) }}
            />
          ) : null}
          {picker?.kind === 'action' ? (
            <ActionPicker
              key={placeKey(picker.place)}
              triggerKinds={definition.triggers.map((tr) => tr.kind)}
              onChoose={(choice) => {
                setPicker(null);
                add(picker.place, choice);
              }}
              onClose={() => setPicker(null)}
            />
          ) : null}
          {picker?.kind === 'trigger' ? <TriggerPicker kinds={kinds} onChoose={chooseTrigger} onClose={() => setPicker(null)} /> : null}
          {notesOpen ? <NotesPanel notes={notes} definition={definition} readOnly={readOnly} onSave={saveNotes} onClose={() => setNotesOpen(false)} /> : null}
          {trigger ? (
            <TriggerPanel
              key={trigger.id}
              trigger={trigger}
              kinds={kinds}
              readOnly={readOnly}
              refusal={unsaved.get(trigger.id) ?? null}
              problem={problems.get(trigger.id) ?? null}
              definition={definition}
              publishedAt={(workflow.status === 'published' || workflow.status === 'paused') && !workflow.hasDraftChanges ? (workflow.lastPublished?.publishedAt ?? null) : null}
              onChange={(next, soon) => draft.edit((def) => replaceTrigger(def, next), soon ? { soon } : {})}
              onLeave={draft.flush}
              onDelete={() => {
                draft.edit((def) => removeTrigger(def, trigger.id));
                setSelected(null);
              }}
              onClose={() => setSelected(null)}
            />
          ) : null}
        </TabsContent>
        <TabsContent value="settings" className="min-h-0 flex-1 overflow-y-auto">
          <SettingsTab draft={draft} notes={notes} onSaveNotes={saveNotes} readOnly={readOnly} />
        </TabsContent>
        <TabsContent value="history" className="min-h-0 flex-1 overflow-y-auto">
          {tab === 'history' ? <EnrollmentsTab workflow={workflow} definition={definition} step={historyStep} onClearStep={() => setHistoryStep(null)} /> : null}
        </TabsContent>
        <TabsContent value="logs" className="min-h-0 flex-1 overflow-y-auto">
          {tab === 'logs' ? <LogsTab workflow={workflow} definition={definition} initial={{ stepId: search.step, outcome: search.outcome }} /> : null}
        </TabsContent>
      </Tabs>
      <VersionsSheet open={versions} workflow={workflow} unsaved={draft.unsaved} onClose={() => setVersions(false)} onReplace={(w) => draft.replace(w, true)} />
      {confirm.dialog}
    </div>
  );
}

export function NoWorkflows({ onCreate }: { onCreate: () => void }) {
  const { t } = useApp();
  return (
    <EmptyState
      icon={WorkflowIcon}
      title={t('automation.list.empty')}
      action={
        <Button variant="primary" onClick={onCreate}>
          {t('automation.list.create')}
        </Button>
      }
    />
  );
}
