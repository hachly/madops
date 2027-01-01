// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Checkbox, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { PersonPicker, usePeople } from '../../shared/people.tsx';
import { useExamplePhone } from '../settings/address-fields.tsx';

export type Target =
  | { kind: 'user'; userId: string }
  | { kind: 'users'; userIds: string[]; mode: 'all-at-once' | 'round-robin' }
  | { kind: 'voicemail' }
  | { kind: 'number'; number: string }
  | { kind: 'menu'; ivrId: string }
  | { kind: 'reject' };

export type TargetKind = Target['kind'];

export type Answering = ToolOutput<'phone-numbers.list'>['numbers'][number]['routing']['ring'];
type Step = Target | NonNullable<Answering['first']>[number];
export type StepKind = Step['kind'];
export interface MenuChoice {
  id: string;
  name: string;
  live?: unknown;
}

const KINDS: readonly TargetKind[] = ['user', 'users', 'voicemail', 'number', 'menu', 'reject'];
const STEP_KINDS: readonly StepKind[] = ['user', 'users', 'owner', 'menu', 'agent', 'number', 'voicemail', 'reject'];
export const UNANSWERED_KINDS: readonly StepKind[] = ['voicemail', 'number', 'agent'];

const isTarget = (step: Step): step is Target => step.kind !== 'agent' && step.kind !== 'owner';

function stepsOf(value: Answering): Step[] {
  const { first = [], ...last } = value;
  return [...first, last];
}

function answeringOf(steps: readonly Step[]): Answering {
  const last = steps.at(-1);
  const first = steps.slice(0, -1).filter((step) => step.kind === 'agent' || step.kind === 'owner' || step.kind === 'menu' || step.kind === 'number');
  const target: Target = last && isTarget(last) ? last : { kind: 'voicemail' };
  return first.length ? { ...target, first } : target;
}

function retarget(kind: TargetKind, from: Target): Target {
  switch (kind) {
    case 'user':
      return { kind, userId: from.kind === 'users' ? (from.userIds[0] ?? '') : '' };
    case 'users':
      return { kind, userIds: from.kind === 'user' && from.userId ? [from.userId] : [], mode: 'all-at-once' };
    case 'number':
      return { kind, number: '' };
    case 'menu':
      return { kind, ivrId: '' };
    default:
      return { kind };
  }
}

export function answeringComplete(value: Answering): boolean {
  return stepsOf(value).every((step) => (step.kind === 'agent' ? step.agentId !== '' : step.kind === 'owner' || targetComplete(step)));
}

export const leadsTo = (value: Answering | null, agentId: string): boolean => (value?.first ?? []).some((step) => step.kind === 'agent' && step.agentId === agentId);

export function targetComplete(target: Target): boolean {
  switch (target.kind) {
    case 'user':
      return target.userId !== '';
    case 'users':
      return target.userIds.length > 0;
    case 'number':
      return target.number.trim() !== '';
    case 'menu':
      return target.ivrId !== '';
    default:
      return true;
  }
}

export function TargetText({ target, menus }: { target: Target; menus?: readonly { id: string; name: string }[] }) {
  const { t } = useApp();
  const { byId } = usePeople();
  switch (target.kind) {
    case 'user':
      return <>{t('messaging.target.ringsUser', { name: byId(target.userId)?.name ?? t('shared.person.someone') })}</>;
    case 'users':
      return <>{t(target.mode === 'round-robin' ? 'messaging.target.ringsInTurn' : 'messaging.target.ringsAll', { count: target.userIds.length })}</>;
    case 'number':
      return <>{t('messaging.target.forwardsTo', { number: displayPhone(target.number) })}</>;
    case 'menu':
      return <>{t('messaging.target.opensMenu', { name: menus?.find((m) => m.id === target.ivrId)?.name ?? t('messaging.target.aMenu') })}</>;
    default:
      return <>{t(`messaging.target.kind.${target.kind}` as MessageKey)}</>;
  }
}

export interface TargetPickerProps {
  value: Target;
  onChange: (target: Target) => void;
  label: string;
  menus: readonly MenuChoice[];
  disabled?: boolean;
  id: string;
}

export function TargetPicker({ value, onChange, ...rest }: TargetPickerProps) {
  const { t } = useApp();
  return (
    <StepPicker
      {...rest}
      value={value}
      kinds={KINDS}
      kindWords={(kind) => t(`messaging.target.kind.${kind}` as MessageKey)}
      onKind={(kind) => onChange(retarget(kind as TargetKind, value))}
      onChange={(step) => (isTarget(step) ? onChange(step) : undefined)}
    />
  );
}

export interface AnswerPickerProps {
  value: Answering;
  onChange: (value: Answering) => void;
  label: string;
  menus: readonly MenuChoice[];
  kinds?: readonly StepKind[];
  id: string;
}

export function AnswerPicker({ value, onChange, label, menus, kinds = STEP_KINDS, id }: AnswerPickerProps) {
  const { t } = useApp();
  const { subAccountId } = useApi();
  const read = useToolQuery('live-ai-agents.list', { limit: 200 });
  const agents = read.data?.agents;
  const steps = stepsOf(value).filter((step) => step.kind !== 'agent' || step.agentId === '' || !agents || agents.some((a) => a.id === step.agentId));
  const nameOf = (agentId: string) => agents?.find((a) => a.id === agentId)?.name ?? t('messaging.answer.anAgent');
  const put = (at: number, step: Step) => onChange(answeringOf(steps.map((s, i) => (i === at ? step : s))));
  const pick = (at: number, kind: StepKind, from: Step) => {
    const last = at === steps.length - 1;
    if (kind === 'agent' || kind === 'owner') {
      const chosen: Step = kind === 'owner' ? { kind } : { kind, agentId: agents?.length === 1 ? (agents[0]?.id ?? '') : '' };
      onChange(answeringOf([...steps.slice(0, at), chosen, ...steps.slice(last ? at : at + 1)]));
    } else onChange(answeringOf([...steps.slice(0, at), retarget(kind, isTarget(from) ? from : { kind: 'voicemail' })]));
  };
  const rows: ReactNode[] = [];
  let before: Step | null = null;
  for (const [at, step] of steps.entries()) {
    const last = at === steps.length - 1;
    if (!last && step.kind === 'menu' && menus.length > 0 && !menus.find((m) => m.id === step.ivrId)?.live) continue;
    const words = before === null ? null : before.kind === 'agent' ? (before.agentId ? t('messaging.answer.whenOff', { name: nameOf(before.agentId) }) : t('messaging.answer.then')) : t(before.kind === 'owner' ? 'messaging.answer.noOwner' : 'messaging.answer.noAnswer');
    const agent = step.kind === 'agent' ? agents?.find((a) => a.id === step.agentId) : undefined;
    const quiet = agent && (agent.status !== 'live' ? 'messaging.answer.notLive' : agent.noCallsWhy === null ? null : 'messaging.answer.voiceOff');
    const offered = STEP_KINDS.filter((kind) => kind === step.kind || (kinds.includes(kind) && (kind === 'agent' ? (agents ?? []).length > 0 : kind === 'menu' ? menus.length > 0 : kind !== 'owner' || !steps.some((s) => s.kind === 'owner'))));
    rows.push(
      <div key={at} className="flex min-w-0 flex-col gap-1.5">
        {words ? <span className="text-caption text-text-muted">{words}</span> : null}
        <StepPicker
          id={at === 0 ? id : `${id}-${at}`}
          label={words ?? label}
          value={step}
          menus={menus}
          kinds={offered}
          kindWords={(kind) => t(`messaging.answer.kind.${kind}` as MessageKey)}
          onKind={(kind) => pick(at, kind, step)}
          onChange={(next) => put(at, next)}
          agents={(agents ?? []).map((a) => ({ id: a.id, name: a.name }))}
        />
        {agent && quiet ? (
          <Link to="/s/$subAccountId/ai-agents/agents/$agentId" params={{ subAccountId, agentId: agent.id }} className="text-caption text-warning hover:underline" data-testid={`${id}-quiet`}>
            {t(quiet, { name: agent.name })}
          </Link>
        ) : null}
      </div>,
    );
    before = step;
    if (step.kind === 'menu') break;
  }
  return <div className="flex min-w-0 flex-col gap-3">{rows}</div>;
}

export function AnswerText({ value, menus }: { value: Answering; menus: readonly MenuChoice[] }) {
  const { t } = useApp();
  const agents = useToolQuery('live-ai-agents.list', value.first?.some((s) => s.kind === 'agent') ? { limit: 200 } : null).data?.agents;
  const step = stepsOf(value).find((s, at, all) => at === all.length - 1 || (s.kind === 'agent' ? !agents || agents.some((a) => a.id === s.agentId) : s.kind !== 'menu' || Boolean(menus.find((m) => m.id === s.ivrId)?.live)));
  if (!step) return null;
  if (step.kind === 'agent') return <>{t('messaging.answer.goesToAgent', { name: agents?.find((a) => a.id === step.agentId)?.name ?? t('messaging.answer.anAgent') })}</>;
  if (step.kind === 'owner') return <>{t('messaging.answer.goesToOwner')}</>;
  return <TargetText target={step} menus={menus} />;
}

interface StepPickerProps {
  value: Step;
  onChange: (step: Step) => void;
  onKind: (kind: StepKind) => void;
  kinds: readonly StepKind[];
  kindWords: (kind: StepKind) => string;
  label: string;
  menus: readonly MenuChoice[];
  agents?: readonly { id: string; name: string }[];
  disabled?: boolean;
  id: string;
}

function StepPicker({ value, onChange, onKind, kinds, kindWords, label, menus, agents = [], disabled = false, id }: StepPickerProps) {
  const { t } = useApp();
  const example = useExamplePhone();
  const { people } = usePeople();
  const active = people.filter((p) => p.status === 'active');
  return (
    <div className="flex min-w-0 flex-col gap-2 sm:flex-row sm:flex-wrap sm:items-start">
      <Select value={value.kind} disabled={disabled} onValueChange={(kind) => onKind(kind as StepKind)}>
        <SelectTrigger aria-label={label} className="w-full sm:w-60" data-testid={`${id}-kind`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {kinds.map((k) => (
            <SelectItem key={k} value={k}>
              {kindWords(k)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {value.kind === 'agent' ? (
        <Select value={value.agentId || undefined} disabled={disabled} onValueChange={(agentId) => onChange({ kind: 'agent', agentId })}>
          <SelectTrigger aria-label={t('messaging.answer.whichAgent')} className="w-full sm:w-48" data-testid={`${id}-agent`}>
            <SelectValue placeholder={t('messaging.answer.pickAgent')} />
          </SelectTrigger>
          <SelectContent>
            {agents.map((a) => (
              <SelectItem key={a.id} value={a.id}>
                {a.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      {value.kind === 'user' ? (
        <div className="w-full sm:w-56">
          <PersonPicker id={`${id}-user`} label={t('messaging.target.whichUser')} value={value.userId || null} disabled={disabled} onChange={(userId) => onChange({ kind: 'user', userId: userId ?? '' })} />
        </div>
      ) : null}
      {value.kind === 'number' ? (
        <Input
          type="tel"
          className="w-full font-mono sm:w-48"
          aria-label={t('messaging.target.whichNumber')}
          placeholder={example}
          value={value.number}
          disabled={disabled}
          onChange={(e) => onChange({ ...value, number: e.target.value })}
          data-testid={`${id}-number`}
        />
      ) : null}
      {value.kind === 'menu' ? (
        <Select value={value.ivrId || undefined} disabled={disabled} onValueChange={(ivrId) => onChange({ kind: 'menu', ivrId })}>
          <SelectTrigger aria-label={t('messaging.target.whichMenu')} className="w-full sm:w-48" data-testid={`${id}-menu`}>
            <SelectValue placeholder={t('messaging.target.pickMenu')} />
          </SelectTrigger>
          <SelectContent>
            {menus.map((m) => (
              <SelectItem key={m.id} value={m.id}>
                {m.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      {value.kind === 'users' ? (
        <div className="flex w-full flex-col gap-2 rounded-md border border-border p-2 sm:w-68" role="group" aria-label={t('messaging.target.whichUsers')}>
          <Select value={value.mode} disabled={disabled} onValueChange={(mode) => onChange({ ...value, mode: mode as 'all-at-once' | 'round-robin' })}>
            <SelectTrigger aria-label={t('messaging.target.mode')} data-testid={`${id}-mode`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all-at-once">{t('messaging.target.mode.all-at-once')}</SelectItem>
              <SelectItem value="round-robin">{t('messaging.target.mode.round-robin')}</SelectItem>
            </SelectContent>
          </Select>
          <ul className="flex max-h-40 flex-col gap-1 overflow-y-auto">
            {active.map((p) => {
              const on = value.userIds.includes(p.id);
              return (
                <li key={p.id}>
                  <label className="flex items-center gap-2 text-small text-text">
                    <Checkbox
                      checked={on}
                      disabled={disabled}
                      onCheckedChange={(checked) => onChange({ ...value, userIds: checked === true ? [...value.userIds, p.id] : value.userIds.filter((u) => u !== p.id) })}
                      data-testid={`${id}-person`}
                    />
                    <span className="truncate">{p.name}</span>
                  </label>
                </li>
              );
            })}
          </ul>
        </div>
      ) : null}
    </div>
  );
}
