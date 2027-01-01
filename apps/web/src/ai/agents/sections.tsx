// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { Link, useNavigate, useRouterState } from '@tanstack/react-router';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Plus, X } from 'lucide-react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { hoursInWords } from '../../automation/calendars/hours-narrowed.tsx';
import { useOfficeHours } from '../../automation/calendars/office-hours.tsx';
import { windowsFor } from '../../automation/calendars/opening-hours.ts';
import { AGENT_TOOL } from '../../automation/workflows/steps.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { AGENTS, KNOWLEDGE, ListedPicker, ListedPickers, WORKFLOWS } from '../../shared/listed-picker.tsx';
import { useWholeList } from '../../shared/pages.tsx';
import { PersonPicker } from '../../shared/people.tsx';
import { TagsPicker } from '../../shared/tag-picker.tsx';
import { OpenTimes } from '../../shared/open-times.tsx';
import { ZonePicker } from '../../shared/zone-picker.tsx';
import { CheckList, Field, toolWords } from '../common.tsx';
import { MergeFieldPicker, withMergeField } from '../../shared/merge-fields.tsx';
import type { FlowStep, FollowUps, Goal, LiveAgent, OpenWindow, TextAction, Weekday, WorkingHours } from '../types.ts';
import { displayPhone } from '@mados/shared/phone';
import { AppLink } from '../../account/parts.tsx';
import { leadsTo } from '../../messaging/phone/target-picker.tsx';
import { numberLabel } from '../../messaging/phone/types.ts';
import { useExamplePhone } from '../../messaging/settings/address-fields.tsx';
import { useBuilder } from './drafts.ts';
import { HAND_OFF, handsOff, isCalendarTool, opportunityFieldWords, standardFieldWords, TOOL_GROUPS, toolGroup, unasked, useAgentOptions } from './options.ts';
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

export function useOpportunityFields(which: 'opportunityFields' | 'settableOpportunityFields' = 'opportunityFields'): { key: string; label: string }[] {
  const { t } = useApp();
  const options = useAgentOptions();
  const custom = useToolQuery('custom-fields.list', { kind: 'opportunity' });
  return [...(options?.[which] ?? []).map((key) => ({ key, label: opportunityFieldWords(key, t) })), ...(custom.data?.fields ?? []).map((f) => ({ key: f.key, label: f.name }))].map((f) => ({ ...f, key: `opportunity.${f.key}` }));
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
  const s = useSection(
    agent,
    'goals',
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
              <ListedPicker of={WORKFLOWS} id={`goal-${i}-workflow`} label={t('ai.agent.goal.workflow')} value={goal.workflowId ?? null} onChange={(workflowId) => set(i, { ...goal, workflowId })} none={t('ai.none')} />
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
  const { readOnly } = useBuilder();
  if (readOnly || followsSteps(agent)) return null;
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
    'flow',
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

const OPPORTUNITY = 'opportunities.customer.update';
const EMPTY_TEXT: TextAction = { key: '', name: '', message: '' };
const TEXT_MAX = 1_000;

const BOOK = 'calendars.bookings.create';
const SEARCH = 'knowledge-bases.search';

const actionsOf = (a: LiveAgent) => ({
  tools: a.tools,
  calendarIds: a.calendarIds,
  workflowIds: a.workflowIds,
  settableFields: a.settableFields,
  settableTags: a.settableTags,
  visibleFields: a.visibleFields,
  textActions: a.textActions,
  knowledgeBaseIds: a.knowledgeBaseIds,
  handoff: { on: handsOff(a), userId: a.handoff.userId, agentIds: a.handoff.agentIds, ticket: a.handoff.ticket ?? null },
  backAfterMinutes: a.backAfterMinutes ?? BACK_AFTER,
  transfer: a.transfer ?? null,
});
type Actions = ReturnType<typeof actionsOf>;

function actionsInput(agent: LiveAgent, { knowledgeBaseIds, handoff, backAfterMinutes, transfer, ...rest }: Actions) {
  const saved = actionsOf(agent);
  const same = (key: keyof Actions, value: unknown) => JSON.stringify(saved[key]) === JSON.stringify(value);
  const { on, ...to } = handoff;
  const follows = on === handsOff(agent) && on === handsOff({ ...agent, handoff: { ...agent.handoff, ...to } });
  return {
    ...rest,
    ...(same('knowledgeBaseIds', knowledgeBaseIds) ? {} : { knowledgeBaseIds }),
    ...(same('handoff', handoff) ? {} : { handoff: follows ? to : handoff }),
    ...(same('backAfterMinutes', backAfterMinutes) ? {} : { backAfterMinutes }),
    ...(same('transfer', transfer) ? {} : { transfer }),
  };
}

const AGENT_TOOLS = { triggerKind: AGENT_TOOL } as const;

function useToolWorkflows() {
  return useWholeList('workflows.list', 'workflows', AGENT_TOOLS).rows;
}

type OwnTool = ReturnType<typeof useToolWorkflows>[number];
const toolName = (w: OwnTool) => w.agentTool?.name || w.name;

function OwnTools({ tools, subAccountId, value, onChange }: { tools: readonly OwnTool[]; subAccountId: string; value: string[]; onChange: (next: string[]) => void }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const navigate = useNavigate();
  const { readOnly } = useBuilder();
  const build = async () => {
    const recipe = (await api.call('workflows.recipes.list', {})).recipes.find((r) => r.id === 'check-on-your-server');
    if (!recipe) return;
    const made = await act({ tool: 'workflows.create', input: { name: recipe.name, type: recipe.type, from: recipe.definition }, done: () => t('ai.agent.tools.built'), refresh: ['workflows.list'] });
    if (made) void navigate({ to: '/s/$subAccountId/automation/workflows/$workflowId', params: { subAccountId, workflowId: made.id } });
  };
  return (
    <Field label={t('ai.agent.section.tools')} hint={t('ai.agent.tools.about')}>
      <CheckList
        idPrefix="own-tool"
        value={value}
        onChange={onChange}
        empty={t('ai.agent.tools.empty')}
        options={tools.map((w) => ({ id: w.id, label: toolName(w), hint: w.agentTool && w.status === 'published' ? w.agentTool.when : t(w.status === 'paused' ? 'ai.agent.tools.paused' : 'ai.agent.tools.unpublished', { name: toolName(w) }) }))}
      />
      {readOnly ? null : (
        <div>
          <Button size="sm" onClick={() => void build()} data-testid="build-tool">
            <Icon icon={Plus} size="sm" />
            {t('ai.agent.tools.build')}
          </Button>
        </div>
      )}
    </Field>
  );
}

const ON_TOP: readonly string[] = [BOOK, SEARCH, HAND_OFF];

function Ability({ id, label, on, linked = false, asked = false, onChange, children }: { id: string; label: string; on: boolean; linked?: boolean; asked?: boolean; onChange: (on: boolean) => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (linked) ref.current?.scrollIntoView({ block: 'center' });
  }, [linked]);
  const shown = on || linked || asked;
  return (
    <div ref={ref} id={id} className="flex min-w-0 flex-col gap-3" data-testid={`section-${id}`} data-open={shown}>
      <label className="flex items-center gap-2 text-body text-text">
        <Checkbox checked={on} onCheckedChange={(next) => onChange(next === true)} data-testid={`may-${id}`} />
        {label}
      </label>
      {shown ? <div className="flex min-w-0 flex-col gap-3 ps-6">{children}</div> : null}
    </div>
  );
}

function TransferAbility({ value, onChange, problem }: { value: Actions['transfer']; onChange: (next: Actions['transfer']) => void; problem: (path: string) => string | null }) {
  const { t } = useApp();
  const example = useExamplePhone();
  const [asked, setAsked] = useState(false);
  const [picked, setPicked] = useState<'user' | 'number'>('user');
  const kind = value ? ('number' in value ? 'number' : 'user') : picked;
  return (
    <Ability
      id="transfer"
      label={t('ai.agent.transfer.on')}
      on={value !== null}
      asked={asked}
      onChange={(on) => {
        setAsked(on && !asked);
        if (!on) onChange(null);
      }}
    >
      <Choose
        id="transfer-kind"
        label={t('ai.agent.transfer.on')}
        value={kind}
        onChange={(next) => {
          setAsked(true);
          setPicked(next);
          onChange(null);
        }}
        options={[
          { value: 'user', label: t('messaging.target.kind.user') },
          { value: 'number', label: t('messaging.target.kind.number') },
        ]}
      />
      {kind === 'user' ? (
        <Field label={t('messaging.target.whichUser')} htmlFor="transfer-user" error={problem('transfer.userId')}>
          <PersonPicker id="transfer-user" label={t('messaging.target.whichUser')} value={value && 'userId' in value ? value.userId : null} onChange={(userId) => onChange(userId ? { userId } : null)} />
        </Field>
      ) : (
        <Field label={t('messaging.target.whichNumber')} htmlFor="transfer-number" error={problem('transfer.number')}>
          <Input
            id="transfer-number"
            type="tel"
            placeholder={example}
            value={value && 'number' in value ? value.number : ''}
            onChange={(e) => {
              setAsked(true);
              setPicked('number');
              onChange(e.target.value.trim() ? { number: e.target.value } : null);
            }}
          />
        </Field>
      )}
    </Ability>
  );
}

export function ActionsSection({ agent, subAccountId }: { agent: LiveAgent; subAccountId: string }) {
  const { t } = useApp();
  const fields = useContactFields();
  const deals = useOpportunityFields();
  const calendars = useToolQuery('calendars.list', {});
  const ownTools = useToolWorkflows();
  const toolWorkflows = new Set(ownTools.map((w) => w.id));
  const used = ownTools.filter((w) => agent.workflowIds.includes(w.id));
  const s = useSection(agent, 'actions', actionsOf, (d) => actionsInput(agent, d));
  const { readOnly } = useBuilder();
  const backAfter = useBackAfter();
  const [choosing, setChoosing] = useState(false);
  const [more, setMore] = useState(false);
  const linked = useRouterState({ select: (r) => r.location.hash }) === 'handoff';
  const options = useAgentOptions();
  const d = s.draft;
  const has = (tool: string) => d.tools.includes(tool);
  const comesAlong = unasked(options, d.tools, agent);
  const others = [...used.map(toolName), ...agent.tools.filter((tool) => !ON_TOP.includes(tool) && !comesAlong.has(tool)).map((tool) => toolWords(tool, t)), ...agent.textActions.map((a) => a.name)];
  const fieldOptions = fields.map((f) => ({ id: f.key, label: f.label }));
  const settableDeals = useOpportunityFields('settableOpportunityFields');
  const setText = (i: number, action: TextAction) => s.setDraft({ ...d, textActions: d.textActions.map((a, n) => (n === i ? action : a)) });
  const setHandoff = (patch: Partial<typeof d.handoff>) => s.setDraft({ ...d, handoff: { ...d.handoff, on: true, ...patch } });
  const all = more || readOnly || s.error !== null;
  const { agentIds, ticket } = agent.handoff;
  const chats = agent.voice?.on !== true || agent.channelAccountIds.length > 0 || agentIds.length > 0 || ticket != null;
  const backField = (
    <Field label={t('ai.agent.back')} htmlFor="handoff-back">
      <Choose
        id="handoff-back"
        value={String(d.backAfterMinutes)}
        onChange={(next) => s.setDraft({ ...d, backAfterMinutes: Number(next) })}
        options={[...BACK_AFTERS, ...(BACK_AFTERS.includes(d.backAfterMinutes) ? [] : [d.backAfterMinutes])].map((minutes) => ({ value: String(minutes), label: backAfter(minutes) }))}
      />
    </Field>
  );
  const calendarsField = (
    <Field label={t('ai.agent.reach.calendars')} error={s.problem('calendarIds')}>
      <CheckList idPrefix="calendar" value={d.calendarIds} onChange={(calendarIds) => s.setDraft({ ...d, calendarIds })} empty={t('ai.agent.reach.noCalendars')} options={(calendars.data?.calendars ?? []).map((c) => ({ id: c.id, label: c.name }))} />
    </Field>
  );
  return (
    <SectionCard id="actions" title={t(agent.voice?.on ? 'ai.agent.section.duringCall' : 'ai.agent.section.actions')} fixed state={s}>
      <Ability id="book" label={t('ai.agent.may.book')} on={has(BOOK)} onChange={(on) => s.setDraft({ ...d, tools: on ? [...d.tools, BOOK] : d.tools.filter((tool) => tool !== BOOK) })}>
        {calendarsField}
      </Ability>
      <Ability
        id="knowledge"
        label={t('ai.agent.may.knowledge')}
        on={d.knowledgeBaseIds.length > 0}
        asked={choosing}
        onChange={(on) => {
          setChoosing(on && !choosing);
          if (!on) s.setDraft({ ...d, knowledgeBaseIds: [], tools: d.tools.filter((tool) => tool !== SEARCH) });
        }}
      >
        <ListedPickers of={KNOWLEDGE} label={t('ai.agent.section.knowledge')} placeholder={t('ai.agent.may.chooseKnowledge')} value={d.knowledgeBaseIds} onChange={(knowledgeBaseIds) => s.setDraft({ ...d, knowledgeBaseIds })} testId="agent-knowledge" />
        {s.problem('knowledgeBaseIds') ? <p className="text-small text-danger">{s.problem('knowledgeBaseIds')}</p> : null}
        <Link to="/s/$subAccountId/ai-agents" params={{ subAccountId }} search={{ type: 'knowledge' }} className="self-start text-small text-text-accent hover:underline">
          {t('ai.agent.knowledge.manage')}
        </Link>
      </Ability>
      <Ability id="handoff" label={t('ai.agent.handoff.on')} on={d.handoff.on} linked={linked} onChange={(on) => setHandoff({ on })}>
        <Field label={t('ai.agent.handoff.person')} htmlFor="handoff-person" hint={t('ai.agent.handoff.personHint')} error={s.problem('handoff.userId')}>
          <PersonPicker id="handoff-person" label={t('ai.agent.handoff.person')} value={d.handoff.userId} onChange={(userId) => setHandoff({ userId })} clearable />
        </Field>
        {chats ? (
          <>
            <Field label={t('ai.agent.handoff.agents')} error={s.problem('handoff.agentIds')}>
              <ListedPickers of={AGENTS} label={t('ai.agent.handoff.agents')} value={d.handoff.agentIds} exclude={[agent.id]} onChange={(agentIds) => setHandoff({ agentIds })} testId="agent-handoffs" />
            </Field>
            <label className="flex items-center gap-2 text-body text-text">
              <Switch checked={d.handoff.ticket !== null} onCheckedChange={(on) => setHandoff({ ticket: on ? { assigneeId: null } : null })} />
              {t('ai.agent.handoff.ticket')}
            </label>
            {d.handoff.ticket ? (
              <Field label={t('ai.agent.handoff.ticketAssignee')} htmlFor="handoff-ticket" error={s.problem('handoff.ticket.assigneeId')}>
                <PersonPicker id="handoff-ticket" label={t('ai.agent.handoff.ticketAssignee')} value={d.handoff.ticket.assigneeId} onChange={(assigneeId) => setHandoff({ ticket: { assigneeId } })} clearable />
              </Field>
            ) : null}
            {backField}
          </>
        ) : null}
      </Ability>
      {agent.voice?.on ? <TransferAbility value={d.transfer} onChange={(transfer) => s.setDraft({ ...d, transfer })} problem={s.problem} /> : null}
      {readOnly ? null : (
        <div className="flex items-center gap-3">
          <Button size="sm" className="shrink-0" aria-expanded={all} onClick={() => setMore(!all)} data-testid="more-actions">
            {t(all ? 'ai.agent.may.fewer' : 'ai.agent.may.more')}
          </Button>
          {!all && others.length > 0 ? <span className="min-w-0 truncate text-body text-text-secondary">{others.join(' · ')}</span> : null}
        </div>
      )}
      {all ? (
        <>
          {TOOL_GROUPS.map((group) => {
            const tools = (options?.tools ?? []).filter((tool) => toolGroup(tool) === group && !ON_TOP.includes(tool) && !comesAlong.has(tool));
            return tools.length ? (
              <Field key={group} label={t(`ai.agent.toolGroup.${group}` as MessageKey)}>
                <CheckList
                  idPrefix={`tool-${group}`}
                  value={d.tools}
                  onChange={(next) => s.setDraft({ ...d, tools: next })}
                  options={tools.map((tool) => ({ id: tool, label: toolWords(tool, t) }))}
                />
              </Field>
            ) : null;
          })}
          {s.problem('tools') ? <p className="text-small text-danger">{s.problem('tools')}</p> : null}
          <OwnTools tools={ownTools} subAccountId={subAccountId} value={d.workflowIds} onChange={(workflowIds) => s.setDraft({ ...d, workflowIds })} />
          {s.problem('workflowIds') && !has('workflows.enrol') ? <p className="text-small text-danger">{s.problem('workflowIds')}</p> : null}
          {!has(BOOK) && d.tools.some(isCalendarTool) ? calendarsField : null}
          {has('workflows.enrol') ? (
            <Field label={t('ai.agent.reach.workflows')} error={s.problem('workflowIds')}>
              <ListedPickers of={WORKFLOWS} label={t('ai.agent.reach.workflows')} value={d.workflowIds.filter((id) => !toolWorkflows.has(id))} exclude={[...toolWorkflows]} onChange={(picked) => s.setDraft({ ...d, workflowIds: [...picked, ...d.workflowIds.filter((id) => toolWorkflows.has(id))] })} testId="agent-workflows" />
            </Field>
          ) : null}
          {has('contacts.update') ? (
            <Field label={t('ai.agent.reach.settableFields')} error={s.problem('settableFields')}>
              <CheckList columns idPrefix="settable" value={d.settableFields} onChange={(settableFields) => s.setDraft({ ...d, settableFields })} options={fieldOptions} />
            </Field>
          ) : null}
          {has(OPPORTUNITY) ? (
            <Field label={t('ai.agent.reach.opportunityFields')} error={s.problem('settableFields')}>
              <CheckList columns idPrefix="settable" value={d.settableFields} onChange={(settableFields) => s.setDraft({ ...d, settableFields })} options={settableDeals.map((f) => ({ id: f.key, label: f.label }))} />
            </Field>
          ) : null}
          {has('records.tags.add') || has('records.tags.remove') ? (
            <Field label={t('ai.agent.reach.tags')} error={s.problem('settableTags')}>
              <TagsPicker value={d.settableTags} onChange={(settableTags) => s.setDraft({ ...d, settableTags })} text={{ label: t('ai.agent.reach.tags'), empty: t('ai.agent.reach.noTags') }} />
            </Field>
          ) : null}
          <Field label={t('ai.agent.reach.visibleFields')} hint={t('ai.agent.reach.visibleFieldsHint')} error={s.problem('visibleFields')}>
            <CheckList columns idPrefix="visible" value={d.visibleFields} onChange={(visibleFields) => s.setDraft({ ...d, visibleFields })} options={fieldOptions} />
            <span className="pt-2 text-small text-text-secondary">{t('records.opportunity.many')}</span>
            <CheckList columns idPrefix="visible" value={d.visibleFields} onChange={(visibleFields) => s.setDraft({ ...d, visibleFields })} options={deals.map((f) => ({ id: f.key, label: f.label }))} />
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
          {chats && !d.handoff.on ? backField : null}
        </>
      ) : null}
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

export const BACK_AFTER = 30;
const BACK_AFTERS: readonly number[] = [30, 60, 240, 1440, 0];

export function useBackAfter() {
  const { t, prefs } = useApp();
  return (minutes: number) => {
    if (!minutes) return t('ai.agent.back.never');
    const [amount, unit] = minutes % 1440 === 0 ? [minutes / 1440, 'day'] : minutes % 60 === 0 ? [minutes / 60, 'hour'] : [minutes, 'minute'];
    return t('ai.agent.back.after', { time: new Intl.NumberFormat(prefs.locale, { style: 'unit', unit, unitDisplay: 'long' }).format(amount) });
  };
}

const DAYS: readonly Weekday[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
const UNITS = ['minutes', 'hours', 'days'] as const;

export function HoursSection({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const office = useOfficeHours();
  const s = useSection(
    agent,
    'hours',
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
  const summary = [agent.workingHours ? hoursInWords(agent.workingHours, t) : null, agent.followUps ? t('ai.agent.summary.followUps', { count: String(agent.followUps.max) }) : null].filter(Boolean).join(' · ');
  return (
    <SectionCard id="hours" title={t('ai.agent.section.hours')} summary={summary || null} state={s}>
      <label className="flex items-center gap-2 text-body text-text">
        <Switch
          checked={hours !== null}
          onCheckedChange={(on) => (on ? office.take(setHours) : setHours(null))}
          data-testid="hours-switch"
        />
        {t('ai.agent.hours.use')}
      </label>
      {office.question}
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
                    <Switch checked={windows.length > 0} onCheckedChange={(on) => setDay(day, on ? windowsFor(day, hours, office.hours) : [])} aria-label={t(`ai.day.${day}` as MessageKey)} />
                    {t(`ai.day.${day}` as MessageKey)}
                  </label>
                  {windows.length === 0 ? <span className="text-small text-text-muted">{t('ai.agent.hours.closed')}</span> : null}
                  {windows.map((w, n) => (
                    <span key={n} className="flex items-center gap-1">
                      <OpenTimes className="w-28 font-mono text-mono" value={w} onChange={(next) => setDay(day, windows.map((x, m) => (m === n ? next : x)))} opens={t('ai.agent.hours.opens')} closes={t('ai.agent.hours.closes')} />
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

type ChannelAccount = ToolOutput<'channel-accounts.list'>['channelAccounts'][number];

const takesMessages = (c: ChannelAccount) => c.channel !== 'sms' || c.abilities.includes('sms') || c.abilities.includes('mms');

function useNumbersAnswered(agent: LiveAgent) {
  const { t } = useApp();
  return useToolQuery('phone-numbers.list', { includeWhatsApp: true })
    .data?.numbers
    .map((n) => ({
      n,
      when: [
        leadsTo(n.routing.ring, agent.id) ? t('ai.agent.calls.first') : null,
        leadsTo(n.routing.unanswered, agent.id) ? t('ai.agent.calls.unanswered') : null,
        n.routing.hours && leadsTo(n.routing.outsideHours, agent.id) ? t('ai.agent.calls.outsideHours') : null,
      ].filter((words) => words !== null),
    }))
    .filter((row) => row.when.length > 0);
}

function CallsPart({ agent, subAccountId, answered }: { agent: LiveAgent; subAccountId: string; answered: ReturnType<typeof useNumbersAnswered> }) {
  const { t } = useApp();
  if (!answered || (answered.length === 0 && agent.voice?.on !== true)) return null;
  const page = `/s/${subAccountId}/settings/phone-numbers`;
  return (
    <div className="flex flex-col gap-1" data-testid="agent-calls">
      <h3 className="text-body-medium text-text">{t('ai.agent.calls.title')}</h3>
      {answered.length === 0 ? (
        <p className="text-small text-text-muted">
          {t('ai.agent.calls.none')}{' '}
          <AppLink href={page} className="text-text-accent hover:underline">
            {t('ai.agent.calls.choose')}
          </AppLink>
        </p>
      ) : (
        <ul className="flex flex-col">
          {answered.map(({ n, when }) => (
            <li key={n.id} className="flex flex-wrap items-center justify-between gap-x-3 py-1 text-body" data-testid="agent-calls-number">
              <AppLink href={`${page}?number=${n.id}`} className="text-text-accent hover:underline">
                {numberLabel(n.name, displayPhone(n.number), (name) => `${name} · ${displayPhone(n.number)}`)}
              </AppLink>
              <span className="text-small text-text-muted">{when.join(' · ')}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function ChannelsSection({ agent, subAccountId }: { agent: LiveAgent; subAccountId: string }) {
  const { t } = useApp();
  const { readOnly } = useBuilder();
  const accounts = useToolQuery('channel-accounts.list', {});
  const kinds = useToolQuery('channels.list', {});
  const chats = (accounts.data?.channelAccounts ?? []).filter((c) => c.channel === 'live-chat');
  const widgets = useWholeList('sites.chat-widgets.list', 'widgets', chats.length ? {} : null);
  const agents = useWholeList('live-ai-agents.list', 'agents', {});
  const s = useSection(
    agent,
    'channels',
    (a) => a.channelAccountIds,
    (channelAccountIds) => ({ channelAccountIds }),
    'live-ai-agents.channels.set',
  );
  const answered = useNumbersAnswered(agent);
  const messaged = (accounts.data?.channelAccounts ?? []).filter(takesMessages);
  const ticked = accounts.data ? messaged.filter((c) => agent.channelAccountIds.includes(c.id)).length : agent.channelAccountIds.length;
  const nameOf = (c: ChannelAccount) => widgets.rows.find((w) => w.channelAccountId === c.id)?.name ?? c.displayName ?? c.name;
  const row = (c: ChannelAccount) => {
    const holder = agents.rows.find((a) => a.id !== agent.id && a.channelAccountIds.includes(c.id));
    const kind = t(c.channel === 'sms' ? 'ai.agent.channels.texts' : (`conversations.channel.${c.channel}` as MessageKey));
    return {
      id: c.id,
      label: nameOf(c),
      disabled: holder !== undefined,
      hint: [kind === nameOf(c) ? null : kind, c.channel === 'live-chat' ? null : c.address, holder ? t('ai.agent.channels.taken', { name: holder.name }) : null, c.status !== 'healthy' ? (c.statusReason ?? c.status) : null].filter(Boolean).join(' · '),
    };
  };
  return (
    <SectionCard id="channels" title={t('ai.agent.section.channels')} summary={[t('ai.agent.summary.channels', { count: String(ticked) }), answered?.length ? t('ai.list.calls', { count: String(answered.length) }) : null].filter(Boolean).join(' · ')} state={s}>
      {agent.status !== 'live' ? <Notice tone="info" title={t('ai.agent.channels.notLive')} /> : null}
      <h3 className="text-body-medium text-text">{t('ai.agent.channels.messages')}</h3>
      <CheckList
        idPrefix="channel"
        value={s.draft}
        onChange={s.setDraft}
        empty={t('ai.agent.channels.none')}
        options={messaged.map(row)}
      />
      {chats
        .filter((c) => s.draft.includes(c.id))
        .map((c) => {
          const code = widgets.rows.find((w) => w.channelAccountId === c.id)?.installCode;
          return code ? <InstallCode key={c.id} name={nameOf(c)} code={code} /> : null;
        })}
      <CallsPart agent={agent} subAccountId={subAccountId} answered={answered} />
      {!readOnly && (kinds.data?.channels ?? []).some((k) => k.connectedAccounts === 0) ? (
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
