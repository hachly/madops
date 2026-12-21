// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useState } from 'react';
import { Plus, X } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { PersonPicker } from '../../shared/people.tsx';
import { TagsPicker } from '../../shared/tag-picker.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { ZonePicker } from '../../shared/zone-picker.tsx';
import { CheckList, Field, toolWords } from '../common.tsx';
import { MergeFieldPicker, withMergeField } from '../../shared/merge-fields.tsx';
import type { FlowStep, FollowUps, Goal, HttpAction, LiveAgent, OpenWindow, TextAction, Weekday, WorkingHours } from '../types.ts';
import { isCalendarTool, standardFieldWords, TOOL_GROUPS, toolGroup, useAgentOptions } from './options.ts';
import { AGENT_READS, SectionCard, useSection } from './section.tsx';

function listed(items: readonly string[], none: string): string {
  return items.length ? items.join(' · ') : none;
}

export function useContactFields(): { key: string; label: string }[] {
  const { t } = useApp();
  const options = useAgentOptions();
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' });
  return [...(options?.standardFields ?? []).map((key) => ({ key, label: standardFieldWords(key, t) })), ...(custom.data?.fields ?? []).map((f) => ({ key: f.key, label: f.name }))];
}

function Choose<V extends string>({ id, value, onChange, options, label }: { id: string; value: V; onChange: (next: V) => void; options: readonly { value: V; label: string }[]; label?: string }) {
  return (
    <Select value={value} onValueChange={(next) => onChange(next as V)}>
      <SelectTrigger id={id} {...(label ? { 'aria-label': label } : {})}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((o) => (
          <SelectItem key={o.value} value={o.value}>
            {o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

const GOAL_KINDS = ['booking', 'email', 'phone', 'field'] as const;

export function GoalsSection({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const fields = useContactFields();
  const workflows = useToolQuery('workflows.list', { limit: 200 });
  const s = useSection(
    agent,
    (a) => a.instructions.goals,
    (goals) => ({ instructions: { goals } }),
  );
  const set = (i: number, goal: Goal) => s.setDraft(s.draft.map((g, n) => (n === i ? goal : g)));
  return (
    <SectionCard id="goals" title={t('ai.agent.section.goals')} summary={listed(agent.instructions.goals.map((g) => t(`ai.agent.goal.${g.kind}` as MessageKey)), t('ai.agent.summary.none'))} invite={agent.instructions.goals.length ? null : { action: t('ai.agent.invite.goalsAction') }} state={s}>
      <ul className="flex flex-col gap-3">
        {s.draft.map((goal, i) => (
          <li key={i} className="flex flex-col gap-2 rounded-md border border-border p-2.5 sm:flex-row sm:flex-wrap sm:items-end" data-testid="goal-row">
            <Field label={t('ai.agent.goal.kind')} htmlFor={`goal-${i}-kind`} className="sm:w-44">
              <Choose
                id={`goal-${i}-kind`}
                value={goal.kind}
                onChange={(kind) => set(i, kind === 'field' ? { ...goal, kind } : { kind, then: goal.then, ...(goal.workflowId ? { workflowId: goal.workflowId } : {}) })}
                options={GOAL_KINDS.map((k) => ({ value: k, label: t(`ai.agent.goal.${k}` as MessageKey) }))}
              />
            </Field>
            {goal.kind === 'field' ? (
              <Field label={t('ai.agent.goal.fieldName')} htmlFor={`goal-${i}-field`} className="sm:w-44" error={s.problem(`instructions.goals.${i}.field`)}>
                <Choose id={`goal-${i}-field`} value={goal.field ?? ''} onChange={(field) => set(i, { ...goal, field })} options={fields.map((f) => ({ value: f.key, label: f.label }))} />
              </Field>
            ) : null}
            <Field label={t('ai.agent.goal.then')} htmlFor={`goal-${i}-then`} className="sm:w-44">
              <Choose
                id={`goal-${i}-then`}
                value={goal.then}
                onChange={(then) => set(i, { ...goal, then })}
                options={[
                  { value: 'end', label: t('ai.agent.goal.thenEnd') },
                  { value: 'continue', label: t('ai.agent.goal.thenContinue') },
                ]}
              />
            </Field>
            <Field label={t('ai.agent.goal.workflow')} htmlFor={`goal-${i}-workflow`} className="sm:w-56" error={s.problem(`instructions.goals.${i}.workflowId`)}>
              <Choose
                id={`goal-${i}-workflow`}
                value={goal.workflowId ?? 'none'}
                onChange={(id) => set(i, { ...goal, workflowId: id === 'none' ? null : id })}
                options={[{ value: 'none', label: t('ai.none') }, ...(workflows.data?.workflows ?? []).map((w) => ({ value: w.id, label: w.name }))]}
              />
            </Field>
            <Button size="icon-sm" variant="ghost" className="sm:ms-auto" aria-label={t('ai.remove')} onClick={() => s.setDraft(s.draft.filter((_, n) => n !== i))}>
              <Icon icon={X} size="sm" />
            </Button>
          </li>
        ))}
      </ul>
      <div>
        <Button size="sm" onClick={() => s.setDraft([...s.draft, { kind: 'booking', then: 'end' }])} data-testid="add-goal">
          <Icon icon={Plus} size="sm" />
          {t('ai.agent.goals.add')}
        </Button>
      </div>
    </SectionCard>
  );
}

const STEP_KINDS = ['ask', 'say', 'branch', 'book', 'handoff', 'end'] as const;

function withoutSaveTo({ saveTo, ...rest }: FlowStep): FlowStep {
  void saveTo;
  return rest;
}

function bookingAsSteps(t: ReturnType<typeof useApp>['t']): NonNullable<LiveAgent['instructions']['flow']> {
  return {
    start: 'step-1',
    steps: [
      { id: 'step-1', kind: 'ask', text: t('ai.agent.steps.booking.ask'), next: 'step-2' },
      { id: 'step-2', kind: 'ask', text: t('ai.agent.steps.booking.when'), next: 'step-3' },
      { id: 'step-3', kind: 'book', text: t('ai.agent.steps.booking.offer'), next: 'step-4' },
      { id: 'step-4', kind: 'say', text: t('ai.agent.steps.booking.done'), next: 'step-5' },
      { id: 'step-5', kind: 'end', next: null },
    ],
  };
}

function followsSteps(agent: LiveAgent): boolean {
  return agent.instructions.flow != null && agent.instructions.flow.off !== true;
}

export function StepsSection({ agent }: { agent: LiveAgent }) {
  return followsSteps(agent) ? <OwnSteps agent={agent} /> : null;
}

export function AddSteps({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const act = useAct();
  if (followsSteps(agent)) return null;
  const startFrom = (flow: NonNullable<LiveAgent['instructions']['flow']>) => act({ tool: 'live-ai-agents.update', input: { id: agent.id, instructions: { flow } }, done: () => t('ai.agent.steps.saved'), refresh: AGENT_READS });
  return (
    <div>
      <Menu>
        <MenuTrigger asChild>
          <Button size="sm" variant="ghost" data-testid="steps-start">
            <Icon icon={Plus} size="sm" />
            {t('ai.agent.steps.add')}
          </Button>
        </MenuTrigger>
        <MenuContent align="start">
          <MenuItem onSelect={() => void startFrom(bookingAsSteps(t))} data-testid="steps-start-booking">
            {t('ai.agent.steps.booking')}
          </MenuItem>
          <MenuItem onSelect={() => void startFrom({ start: 'step-1', steps: [{ id: 'step-1', kind: 'ask', text: '', next: null }] })} data-testid="steps-start-blank">
            {t('ai.agent.steps.blank')}
          </MenuItem>
        </MenuContent>
      </Menu>
    </div>
  );
}

function OwnSteps({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const fields = useContactFields();
  const s = useSection(
    agent,
    (a) => a.instructions.flow,
    (flow) => ({ instructions: { flow } }),
  );
  const flow = s.draft;
  const steps = flow?.steps ?? [];
  const setStep = (i: number, step: FlowStep) => flow && s.setDraft({ ...flow, steps: steps.map((st, n) => (n === i ? step : st)) });
  const nextId = () => {
    let n = steps.length + 1;
    while (steps.some((st) => st.id === `step-${n}`)) n += 1;
    return `step-${n}`;
  };
  const stepOptions = [{ value: 'none', label: t('ai.agent.flow.noNext') }, ...steps.map((st, n) => ({ value: st.id, label: t('ai.agent.flow.stepName', { number: n + 1, kind: t(`ai.agent.flow.kind.${st.kind}` as MessageKey) }) }))];
  return (
    <SectionCard id="flow" title={t('ai.agent.section.steps')} summary={agent.voice?.on ? `${t('ai.agent.summary.flow', { count: String(agent.instructions.flow?.steps.length ?? 0) })} · ${t('ai.agent.steps.guidance')}` : t('ai.agent.summary.flow', { count: String(agent.instructions.flow?.steps.length ?? 0) })} state={s}>
      {agent.voice?.on ? <p className="text-caption text-text-muted" data-testid="steps-guidance">{t('ai.agent.steps.guidance')}</p> : null}
      {flow ? (
        <>
          <ol className="flex flex-col gap-3">
            {steps.map((step, i) => (
              <li key={step.id} className="flex flex-col gap-2 rounded-md border border-border p-2.5" data-testid="flow-step">
                <div className="flex items-center gap-2">
                  <span className="font-mono text-mono-meta text-text-muted">{t('ai.agent.flow.stepNumber', { number: i + 1 })}</span>
                  {flow.start === step.id ? <span className="text-small text-text-accent">{t('ai.agent.flow.start')}</span> : null}
                  <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('ai.remove')} onClick={() => s.setDraft({ ...flow, steps: steps.filter((_, n) => n !== i) })}>
                    <Icon icon={X} size="sm" />
                  </Button>
                </div>
                <div className="grid gap-2 sm:grid-cols-2">
                  <Field label={t('ai.agent.flow.kind')} htmlFor={`step-${i}-kind`}>
                    <Choose id={`step-${i}-kind`} value={step.kind} onChange={(kind) => setStep(i, { ...step, kind })} options={STEP_KINDS.map((k) => ({ value: k, label: t(`ai.agent.flow.kind.${k}` as MessageKey) }))} />
                  </Field>
                  {step.kind !== 'branch' && step.kind !== 'end' ? (
                    <Field label={t('ai.agent.flow.next')} htmlFor={`step-${i}-next`} error={s.problem(`instructions.flow.steps.${i}.next`)}>
                      <Choose id={`step-${i}-next`} value={step.next ?? 'none'} onChange={(next) => setStep(i, { ...step, next: next === 'none' ? null : next })} options={stepOptions.filter((o) => o.value !== step.id)} />
                    </Field>
                  ) : null}
                </div>
                {step.kind !== 'end' ? (
                  <Field label={t(step.kind === 'ask' ? 'ai.agent.flow.question' : 'ai.agent.flow.text')} htmlFor={`step-${i}-text`}>
                    <Textarea id={`step-${i}-text`} rows={2} value={step.text ?? ''} onChange={(e) => setStep(i, { ...step, text: e.target.value })} />
                  </Field>
                ) : null}
                {step.kind === 'ask' ? (
                  <Field label={t('ai.agent.flow.saveTo')} htmlFor={`step-${i}-save`}>
                    <Choose
                      id={`step-${i}-save`}
                      value={step.saveTo ?? 'none'}
                      onChange={(saveTo) => setStep(i, saveTo === 'none' ? withoutSaveTo(step) : { ...step, saveTo })}
                      options={[{ value: 'none', label: t('ai.none') }, ...fields.map((f) => ({ value: f.key, label: f.label }))]}
                    />
                  </Field>
                ) : null}
                {step.kind === 'branch' ? (
                  <div className="flex flex-col gap-2">
                    {(step.branches ?? []).map((branch, b) => (
                      <div key={b} className="grid items-end gap-2 sm:grid-cols-2">
                        <Field label={t('ai.agent.flow.when')} htmlFor={`step-${i}-when-${b}`}>
                          <Input id={`step-${i}-when-${b}`} value={branch.when} onChange={(e) => setStep(i, { ...step, branches: (step.branches ?? []).map((x, m) => (m === b ? { ...x, when: e.target.value } : x)) })} />
                        </Field>
                        <div className="flex items-end gap-1">
                          <Field label={t('ai.agent.flow.goTo')} htmlFor={`step-${i}-to-${b}`} className="flex-1" error={s.problem(`instructions.flow.steps.${i}.branches.${b}.next`)}>
                            <Choose id={`step-${i}-to-${b}`} value={branch.next} onChange={(next) => setStep(i, { ...step, branches: (step.branches ?? []).map((x, m) => (m === b ? { ...x, next } : x)) })} options={stepOptions.filter((o) => o.value !== 'none' && o.value !== step.id)} />
                          </Field>
                          <Button size="icon-sm" variant="ghost" aria-label={t('ai.remove')} onClick={() => setStep(i, { ...step, branches: (step.branches ?? []).filter((_, m) => m !== b) })}>
                            <Icon icon={X} size="sm" />
                          </Button>
                        </div>
                      </div>
                    ))}
                    <div>
                      <Button size="sm" variant="ghost" onClick={() => setStep(i, { ...step, branches: [...(step.branches ?? []), { when: '', next: steps.find((st) => st.id !== step.id)?.id ?? step.id }] })}>
                        <Icon icon={Plus} size="sm" />
                        {t('ai.agent.flow.addBranch')}
                      </Button>
                    </div>
                  </div>
                ) : null}
              </li>
            ))}
          </ol>
          <div className="flex flex-wrap items-end gap-2">
            <Button size="sm" onClick={() => s.setDraft({ ...flow, steps: [...steps, { id: nextId(), kind: 'say', text: '', next: null }] })} data-testid="add-step">
              <Icon icon={Plus} size="sm" />
              {t('ai.agent.flow.addStep')}
            </Button>
            {steps.length > 1 ? (
              <Field label={t('ai.agent.flow.startAt')} htmlFor="flow-start" className="ms-auto w-56" error={s.problem('instructions.flow.start')}>
                <Choose id="flow-start" value={flow.start} onChange={(start) => s.setDraft({ ...flow, start })} options={stepOptions.filter((o) => o.value !== 'none')} />
              </Field>
            ) : null}
          </div>
        </>
      ) : null}
    </SectionCard>
  );
}

export function KnowledgeSection({ agent, subAccountId }: { agent: LiveAgent; subAccountId: string }) {
  const { t } = useApp();
  const bases = useToolQuery('knowledge-bases.list', { limit: 200 });
  const s = useSection(
    agent,
    (a) => a.knowledgeBaseIds,
    (knowledgeBaseIds) => ({ knowledgeBaseIds }),
  );
  return (
    <SectionCard
      id="knowledge"
      title={t('ai.agent.section.knowledge')}
      summary={listed((bases.data?.knowledgeBases ?? []).filter((b) => agent.knowledgeBaseIds.includes(b.id)).map((b) => b.name), t('ai.agent.summary.none'))}
      invite={agent.knowledgeBaseIds.length ? null : { action: t('ai.agent.invite.knowledgeAction') }}
      state={s}
      actions={
        <Button size="sm" variant="ghost" asChild>
          <Link to="/s/$subAccountId/ai-agents" params={{ subAccountId }} search={{ type: 'knowledge' }}>
            {t('ai.agent.knowledge.manage')}
          </Link>
        </Button>
      }
    >
      <CheckList
        idPrefix="kb"
        value={s.draft}
        onChange={s.setDraft}
        empty={t('ai.agent.knowledge.none')}
        options={(bases.data?.knowledgeBases ?? []).map((kb) => ({ id: kb.id, label: kb.name }))}
      />
    </SectionCard>
  );
}

const EMPTY_ACTION: HttpAction = { key: '', name: '', method: 'GET', url: '', params: [] };
const EMPTY_TEXT: TextAction = { key: '', name: '', message: '' };
const TEXT_MAX = 1_000;

export function ActionsSection({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const fields = useContactFields();
  const calendars = useToolQuery('calendars.list', {});
  const workflows = useToolQuery('workflows.list', { limit: 200 });
  const s = useSection(
    agent,
    (a) => ({ tools: a.tools, calendarIds: a.calendarIds, workflowIds: a.workflowIds, settableFields: a.settableFields, settableTags: a.settableTags, visibleFields: a.visibleFields, httpActions: a.httpActions, textActions: a.textActions }),
    (d) => d,
  );
  const options = useAgentOptions();
  const d = s.draft;
  const has = (tool: string) => d.tools.includes(tool);
  const fieldOptions = fields.map((f) => ({ id: f.key, label: f.label }));
  const setAction = (i: number, action: HttpAction) => s.setDraft({ ...d, httpActions: d.httpActions.map((a, n) => (n === i ? action : a)) });
  const setText = (i: number, action: TextAction) => s.setDraft({ ...d, textActions: d.textActions.map((a, n) => (n === i ? action : a)) });
  return (
    <SectionCard id="actions" title={t('ai.agent.section.actions')} summary={listed([...agent.tools.map(toolWords), ...agent.httpActions.map((a) => a.name), ...agent.textActions.map((a) => a.name)], t('ai.agent.summary.none'))} invite={agent.tools.length || agent.httpActions.length || agent.textActions.length ? null : { action: t('ai.agent.invite.actionsAction') }} state={s}>
      {TOOL_GROUPS.map((group) => {
        const tools = (options?.tools ?? []).filter((tool) => toolGroup(tool) === group);
        return tools.length ? (
          <Field key={group} label={t(`ai.agent.toolGroup.${group}` as MessageKey)}>
            <CheckList idPrefix={`tool-${group}`} value={d.tools} onChange={(next) => s.setDraft({ ...d, tools: next })} options={tools.map((tool) => ({ id: tool, label: toolWords(tool) }))} />
          </Field>
        ) : null;
      })}
      {s.problem('tools') ? <p className="text-small text-danger">{s.problem('tools')}</p> : null}
      {d.tools.some(isCalendarTool) ? (
        <Field label={t('ai.agent.reach.calendars')} error={s.problem('calendarIds')}>
          <CheckList idPrefix="calendar" value={d.calendarIds} onChange={(calendarIds) => s.setDraft({ ...d, calendarIds })} empty={t('ai.agent.reach.noCalendars')} options={(calendars.data?.calendars ?? []).map((c) => ({ id: c.id, label: c.name }))} />
        </Field>
      ) : null}
      {has('workflows.enrol') ? (
        <Field label={t('ai.agent.reach.workflows')} error={s.problem('workflowIds')}>
          <CheckList idPrefix="workflow" value={d.workflowIds} onChange={(workflowIds) => s.setDraft({ ...d, workflowIds })} empty={t('ai.agent.reach.noWorkflows')} options={(workflows.data?.workflows ?? []).map((w) => ({ id: w.id, label: w.name }))} />
        </Field>
      ) : null}
      {has('contacts.update') ? (
        <Field label={t('ai.agent.reach.settableFields')} error={s.problem('settableFields')}>
          <CheckList columns idPrefix="settable" value={d.settableFields} onChange={(settableFields) => s.setDraft({ ...d, settableFields })} options={fieldOptions} />
        </Field>
      ) : null}
      {has('records.tags.add') || has('records.tags.remove') ? (
        <Field label={t('ai.agent.reach.tags')} error={s.problem('settableTags')}>
          <TagsPicker value={d.settableTags} onChange={(settableTags) => s.setDraft({ ...d, settableTags })} text={{ label: t('ai.agent.reach.tags'), empty: t('ai.agent.reach.noTags') }} />
        </Field>
      ) : null}
      <Field label={t('ai.agent.reach.visibleFields')} hint={t('ai.agent.reach.visibleFieldsHint')} error={s.problem('visibleFields')}>
        <CheckList columns idPrefix="visible" value={d.visibleFields} onChange={(visibleFields) => s.setDraft({ ...d, visibleFields })} options={fieldOptions} />
      </Field>
      <Field label={t('ai.agent.http.title')}>
        <ul className="flex flex-col gap-3">
          {d.httpActions.map((action, i) => (
            <li key={i} className="flex flex-col gap-2 rounded-md border border-border p-2.5" data-testid="http-action">
              <div className="grid gap-2 sm:grid-cols-2">
                <Field label={t('ai.agent.http.name')} htmlFor={`http-${i}-name`} error={s.problem(`httpActions.${i}.name`)}>
                  <Input
                    id={`http-${i}-name`}
                    value={action.name}
                    onChange={(e) => setAction(i, { ...action, name: e.target.value, key: action.key || slug(e.target.value) })}
                  />
                </Field>
                <Field label={t('ai.agent.http.key')} htmlFor={`http-${i}-key`} error={s.problem(`httpActions.${i}.key`)}>
                  <Input id={`http-${i}-key`} className="font-mono text-mono" value={action.key} onChange={(e) => setAction(i, { ...action, key: slug(e.target.value) })} />
                </Field>
              </div>
              <div className="flex flex-col gap-2 sm:flex-row sm:items-end">
                <Field label={t('ai.agent.http.method')} htmlFor={`http-${i}-method`} className="sm:w-28">
                  <Choose
                    id={`http-${i}-method`}
                    value={action.method}
                    onChange={(method) => setAction(i, { ...action, method })}
                    options={[
                      { value: 'GET', label: 'GET' },
                      { value: 'POST', label: 'POST' },
                    ]}
                  />
                </Field>
                <Field label={t('ai.agent.http.url')} htmlFor={`http-${i}-url`} className="flex-1" error={s.problem(`httpActions.${i}.url`)}>
                  <Input id={`http-${i}-url`} inputMode="url" className="font-mono text-mono" value={action.url} onChange={(e) => setAction(i, { ...action, url: e.target.value })} />
                </Field>
              </div>
              <Field label={t('ai.agent.http.params')} hint={t('ai.agent.http.paramsHint')}>
                <Input
                  value={action.params.map((p) => p.name).join(', ')}
                  onChange={(e) =>
                    setAction(i, {
                      ...action,
                      params: e.target.value
                        .split(',')
                        .map((name) => name.trim())
                        .filter(Boolean)
                        .map((name) => action.params.find((p) => p.name === name) ?? { name }),
                    })
                  }
                  aria-label={t('ai.agent.http.params')}
                />
              </Field>
              <div>
                <Button size="sm" variant="ghost" onClick={() => s.setDraft({ ...d, httpActions: d.httpActions.filter((_, n) => n !== i) })}>
                  <Icon icon={X} size="sm" />
                  {t('ai.remove')}
                </Button>
              </div>
            </li>
          ))}
        </ul>
        <div>
          <Button size="sm" onClick={() => s.setDraft({ ...d, httpActions: [...d.httpActions, EMPTY_ACTION] })} data-testid="add-http-action">
            <Icon icon={Plus} size="sm" />
            {t('ai.agent.http.add')}
          </Button>
        </div>
      </Field>
      <Field label={t('ai.agent.text.title')}>
        <ul className="flex flex-col gap-3">
          {d.textActions.map((action, i) => (
            <li key={i} className="flex flex-col gap-2 rounded-md border border-border p-2.5" data-testid="text-action">
              <div className="grid gap-2 sm:grid-cols-2">
                <Field label={t('ai.agent.text.name')} htmlFor={`text-${i}-name`} error={s.problem(`textActions.${i}.name`)}>
                  <Input
                    id={`text-${i}-name`}
                    value={action.name}
                    placeholder={t('ai.agent.text.namePlaceholder')}
                    onChange={(e) => setText(i, { ...action, name: e.target.value, key: action.key || slug(e.target.value) })}
                  />
                </Field>
                <Field label={t('ai.agent.text.key')} htmlFor={`text-${i}-key`} error={s.problem(`textActions.${i}.key`)}>
                  <Input id={`text-${i}-key`} className="font-mono text-mono" value={action.key} onChange={(e) => setText(i, { ...action, key: slug(e.target.value) })} />
                </Field>
              </div>
              <Field label={t('ai.agent.text.message')} htmlFor={`text-${i}-message`} hint={t('ai.agent.text.messageHint', { count: String(TEXT_MAX - action.message.length) })} error={s.problem(`textActions.${i}.message`)}>
                <Textarea id={`text-${i}-message`} rows={3} maxLength={TEXT_MAX} value={action.message} onChange={(e) => setText(i, { ...action, message: e.target.value })} />
              </Field>
              <div className="flex flex-wrap gap-2">
                <MergeFieldPicker onPick={(field) => setText(i, { ...action, message: withMergeField(action.message, field).slice(0, TEXT_MAX) })} />
                <Button size="sm" variant="ghost" onClick={() => s.setDraft({ ...d, textActions: d.textActions.filter((_, n) => n !== i) })}>
                  <Icon icon={X} size="sm" />
                  {t('ai.remove')}
                </Button>
              </div>
            </li>
          ))}
        </ul>
        {d.textActions.length < 10 ? (
          <div>
            <Button size="sm" onClick={() => s.setDraft({ ...d, textActions: [...d.textActions, EMPTY_TEXT] })} data-testid="add-text-action">
              <Icon icon={Plus} size="sm" />
              {t('ai.agent.text.add')}
            </Button>
          </div>
        ) : null}
      </Field>
    </SectionCard>
  );
}

function slug(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 60);
}

export function HandoffSection({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const agents = useToolQuery('live-ai-agents.list', { limit: 200 });
  const s = useSection(
    agent,
    (a) => ({ userId: a.handoff.userId, agentIds: a.handoff.agentIds, ticket: a.handoff.ticket ?? null }),
    (handoff) => ({ handoff }),
  );
  const d = s.draft;
  return (
    <SectionCard id="handoff" title={t('ai.agent.section.handoff')} state={s}>
      <Field label={t('ai.agent.handoff.person')} htmlFor="handoff-person" hint={t('ai.agent.handoff.personHint')} error={s.problem('handoff.userId')}>
        <PersonPicker id="handoff-person" label={t('ai.agent.handoff.person')} value={d.userId} onChange={(userId) => s.setDraft({ ...d, userId })} clearable />
      </Field>
      <Field label={t('ai.agent.handoff.agents')} error={s.problem('handoff.agentIds')}>
        <CheckList
          idPrefix="handoff-agent"
          value={d.agentIds}
          onChange={(agentIds) => s.setDraft({ ...d, agentIds })}
          empty={t('ai.agent.handoff.noAgents')}
          options={(agents.data?.agents ?? []).filter((a) => a.id !== agent.id).map((a) => ({ id: a.id, label: a.name }))}
        />
      </Field>
      <label className="flex items-center gap-2 text-body text-text">
        <Switch checked={d.ticket !== null} onCheckedChange={(on) => s.setDraft({ ...d, ticket: on ? { assigneeId: null } : null })} />
        {t('ai.agent.handoff.ticket')}
      </label>
      {d.ticket ? (
        <Field label={t('ai.agent.handoff.ticketAssignee')} htmlFor="handoff-ticket" error={s.problem('handoff.ticket.assigneeId')}>
          <PersonPicker id="handoff-ticket" label={t('ai.agent.handoff.ticketAssignee')} value={d.ticket.assigneeId} onChange={(assigneeId) => s.setDraft({ ...d, ticket: { assigneeId } })} clearable />
        </Field>
      ) : null}
    </SectionCard>
  );
}

const DAYS: readonly Weekday[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
const UNITS = ['minutes', 'hours', 'days'] as const;

export function HoursSection({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const { zone: businessZone } = useBusinessZone();
  const s = useSection(
    agent,
    (a) => ({ workingHours: a.workingHours, outsideHours: a.outsideHours, followUps: a.followUps }),
    (d) => d,
  );
  const d = s.draft;
  const hours = d.workingHours;
  const setHours = (next: WorkingHours | null) => s.setDraft({ ...d, workingHours: next });
  const follow = d.followUps;
  const setFollow = (next: FollowUps) => s.setDraft({ ...d, followUps: next });
  const dayWindows = (day: Weekday): OpenWindow[] => hours?.weekly.find((w) => w.day === day)?.windows ?? [];
  const setDay = (day: Weekday, windows: OpenWindow[]) => {
    if (!hours) return;
    const weekly = DAYS.flatMap((x) => {
      const w = x === day ? windows : dayWindows(x);
      return w.length ? [{ day: x, windows: w }] : [];
    });
    setHours({ ...hours, weekly });
  };
  return (
    <SectionCard id="hours" title={t('ai.agent.section.hours')} state={s}>
      <label className="flex items-center gap-2 text-body text-text">
        <Switch
          checked={hours !== null}
          onCheckedChange={(on) =>
            setHours(on ? { timeZone: businessZone, weekly: DAYS.slice(0, 5).map((day) => ({ day, windows: [{ opens: '09:00', closes: '17:00' }] })), exceptions: [] } : null)
          }
          data-testid="hours-switch"
        />
        {t('ai.agent.hours.use')}
      </label>
      {hours ? (
        <>
          <Field label={t('ai.agent.hours.timeZone')} htmlFor="hours-zone" error={s.problem('workingHours.timeZone')}>
            <ZonePicker id="hours-zone" className="sm:w-64" value={hours.timeZone} onChange={(timeZone) => setHours({ ...hours, timeZone })} label={t('ai.agent.hours.timeZone')} testId="hours-zone" />
          </Field>
          <ul className="flex flex-col gap-1.5">
            {DAYS.map((day) => {
              const windows = dayWindows(day);
              return (
                <li key={day} className="flex flex-wrap items-center gap-2">
                  <label className="flex w-28 items-center gap-2 text-body text-text">
                    <Switch checked={windows.length > 0} onCheckedChange={(on) => setDay(day, on ? [{ opens: '09:00', closes: '17:00' }] : [])} aria-label={t(`ai.day.${day}` as MessageKey)} />
                    {t(`ai.day.${day}` as MessageKey)}
                  </label>
                  {windows.length === 0 ? <span className="text-small text-text-muted">{t('ai.agent.hours.closed')}</span> : null}
                  {windows.map((w, n) => (
                    <span key={n} className="flex items-center gap-1">
                      <Input type="time" className="w-28 font-mono text-mono" aria-label={t('ai.agent.hours.opens')} value={w.opens} onChange={(e) => setDay(day, windows.map((x, m) => (m === n ? { ...x, opens: e.target.value } : x)))} />
                      <span className="text-text-muted">–</span>
                      <Input type="time" className="w-28 font-mono text-mono" aria-label={t('ai.agent.hours.closes')} value={w.closes} onChange={(e) => setDay(day, windows.map((x, m) => (m === n ? { ...x, closes: e.target.value } : x)))} />
                    </span>
                  ))}
                </li>
              );
            })}
          </ul>
          {s.problem('workingHours') ? <p className="text-small text-danger">{s.problem('workingHours')}</p> : null}
          <Field label={t('ai.agent.hours.outside')} htmlFor="outside-hours">
            <Choose
              id="outside-hours"
              value={d.outsideHours}
              onChange={(outsideHours) => s.setDraft({ ...d, outsideHours })}
              options={[
                { value: 'reply', label: t('ai.agent.hours.outsideReply') },
                { value: 'silent', label: t('ai.agent.hours.outsideSilent') },
              ]}
            />
          </Field>
        </>
      ) : null}
      <label className="flex items-center gap-2 text-body text-text">
        <Switch checked={d.followUps !== null} onCheckedChange={(on) => s.setDraft({ ...d, followUps: on ? { after: [{ amount: 1, unit: 'days' }], max: 1, purpose: 'marketing' } : null })} data-testid="follow-ups-switch" />
        {t('ai.agent.followUps.use')}
      </label>
      {follow ? (
        <div className="flex flex-col gap-2">
          {follow.after.map((after, i) => (
            <div key={i} className="flex items-center gap-2">
              <span className="w-24 text-body text-text-secondary">{t('ai.agent.followUps.nth', { number: i + 1 })}</span>
              <Input
                type="number"
                min={1}
                className="w-20 font-mono text-mono"
                aria-label={t('ai.agent.followUps.amount')}
                value={after.amount}
                onChange={(e) => setFollow({ ...follow, after: follow.after.map((x, n) => (n === i ? { ...x, amount: Math.max(1, Number(e.target.value) || 1) } : x)) })}
              />
              <div className="w-32">
                <Choose
                  id={`follow-${i}-unit`}
                  label={t('ai.agent.followUps.unit')}
                  value={after.unit}
                  onChange={(unit) => setFollow({ ...follow, after: follow.after.map((x, n) => (n === i ? { ...x, unit } : x)) })}
                  options={UNITS.map((u) => ({ value: u, label: t(`ai.unit.${u}` as MessageKey) }))}
                />
              </div>
              {follow.after.length > 1 ? (
                <Button size="icon-sm" variant="ghost" aria-label={t('ai.remove')} onClick={() => setFollow({ ...follow, after: follow.after.filter((_, n) => n !== i) })}>
                  <Icon icon={X} size="sm" />
                </Button>
              ) : null}
            </div>
          ))}
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" variant="ghost" onClick={() => setFollow({ ...follow, after: [...follow.after, { amount: 1, unit: 'days' }] })}>
              <Icon icon={Plus} size="sm" />
              {t('ai.agent.followUps.add')}
            </Button>
          </div>
          <Field label={t('ai.agent.followUps.max')} htmlFor="follow-max" error={s.problem('followUps.max')}>
            <Input id="follow-max" type="number" min={1} className="w-24 font-mono text-mono" value={follow.max} onChange={(e) => setFollow({ ...follow, max: Math.max(1, Number(e.target.value) || 1) })} />
          </Field>
        </div>
      ) : null}
    </SectionCard>
  );
}

function SetUpLink({ channel, subAccountId }: { channel: string; subAccountId: string }) {
  const { t } = useApp();
  const words = t('ai.agent.channels.setUp');
  if (channel === 'live-chat') {
    return (
      <Link to="/s/$subAccountId/sites" params={{ subAccountId }} search={{ type: 'chat-widget' }}>
        {words}
      </Link>
    );
  }
  const section = channel === 'sms' || channel === 'mms' || channel === 'call' ? 'phone-numbers' : channel === 'email' ? 'email' : 'channels';
  return (
    <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section }}>
      {words}
    </Link>
  );
}

function InstallCode({ name, code }: { name: string; code: string }) {
  const { t } = useApp();
  const [copied, setCopied] = useState(false);
  return (
    <Field label={t('ai.agent.channels.install', { name })} htmlFor={`install-${name}`}>
      <div className="flex flex-col gap-2">
        <Textarea id={`install-${name}`} readOnly rows={3} className="font-mono text-mono-small" value={code} />
        <div>
          <Button size="sm" variant="ghost" onClick={() => void navigator.clipboard.writeText(code).then(() => setCopied(true), () => setCopied(false))}>
            {copied ? t('ai.agent.channels.copied') : t('ai.agent.channels.copy')}
          </Button>
        </div>
      </div>
    </Field>
  );
}

export function ChannelsSection({ agent, subAccountId }: { agent: LiveAgent; subAccountId: string }) {
  const { t } = useApp();
  const accounts = useToolQuery('channel-accounts.list', {});
  const kinds = useToolQuery('channels.list', {});
  const chats = (accounts.data?.channelAccounts ?? []).filter((c) => c.channel === 'live-chat');
  const widgets = useToolQuery('sites.chat-widgets.list', chats.length ? { limit: 100 } : null);
  const s = useSection(
    agent,
    (a) => a.channelAccountIds,
    (channelAccountIds) => ({ channelAccountIds }),
    'live-ai-agents.channels.set',
  );
  return (
    <SectionCard id="channels" title={t('ai.agent.section.channels')} summary={t('ai.agent.summary.channels', { count: String(agent.channelAccountIds.length) })} state={s}>
      {agent.status !== 'live' ? <Notice tone="info" title={t('ai.agent.channels.notLive')} /> : null}
      <CheckList
        idPrefix="channel"
        value={s.draft}
        onChange={s.setDraft}
        empty={t('ai.agent.channels.none')}
        options={(accounts.data?.channelAccounts ?? []).map((c) => ({
          id: c.id,
          label: c.displayName ?? c.name,
          hint: [t(`conversations.channel.${c.channel}` as MessageKey), c.address, c.status !== 'healthy' ? (c.statusReason ?? c.status) : null].filter(Boolean).join(' · '),
        }))}
      />
      {chats
        .filter((c) => s.draft.includes(c.id))
        .map((c) => {
          const code = (widgets.data?.widgets ?? []).find((w) => w.channelAccountId === c.id)?.installCode;
          return code ? <InstallCode key={c.id} name={c.displayName ?? c.name} code={code} /> : null;
        })}
      {(kinds.data?.channels ?? []).some((k) => k.connectedAccounts === 0) ? (
        <div className="flex flex-col gap-1" data-testid="channels-not-set-up">
          <p className="text-small text-text-muted">{t('ai.agent.channels.notSetUp')}</p>
          <ul className="flex flex-col">
            {(kinds.data?.channels ?? [])
              .filter((k) => k.connectedAccounts === 0)
              .map((k) => (
                <li key={k.channel} className="flex items-center justify-between gap-3 py-1 text-body">
                  <span className="text-text">{k.name}</span>
                  <SetUpLink channel={k.channel} subAccountId={subAccountId} />
                </li>
              ))}
          </ul>
        </div>
      ) : null}
    </SectionCard>
  );
}
