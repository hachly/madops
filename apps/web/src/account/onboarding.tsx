// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Checkbox, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { ArrowDown, ArrowUp, Circle, CircleCheck, ListChecks, Plus, Sparkles, Trash2 } from 'lucide-react';
import { useLocation } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { track } from '../api/analytics.ts';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolName } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { useOpenAssistant } from '../shell/assistant-panel.tsx';
import { useToast } from '../shell/toasts.tsx';
import { useOpenSetupStep, useSetupReturn } from './setup-steps.tsx';
import { AppLink, errorOf, Loaded } from './parts.tsx';

interface Step {
  id: string;
  title: string;
  kind: string | null;
  done: boolean;
  skipped: boolean;
}

interface Checklist {
  brandId: string;
  on: boolean;
  steps: Step[];
  visible: boolean;
}

const SET_UP_AT: Readonly<Record<string, { at: string; tool: ToolName }>> = {
  address: { at: 'settings/business-profile', tool: 'clients.update' },
  logo: { at: 'settings/business-profile', tool: 'clients.update' },
  calendar: { at: 'calendars', tool: 'calendars.create' },
  forms: { at: 'sites?type=form&status=draft', tool: 'sites.projects.publish' },
  workflows: { at: 'automation', tool: 'workflows.publish' },
  'phone-number': { at: 'settings/phone-numbers', tool: 'phone-numbers.buy' },
  registration: { at: 'settings/phone-registration', tool: 'a2p-brands.create' },
  payments: { at: 'payments/settings/payment-accounts', tool: 'payments.accounts.connect' },
  contacts: { at: 'contacts', tool: 'contacts.import.start' },
};
const KINDS = Object.keys(SET_UP_AT);
const SET_UP_TOOLS: readonly ToolName[] = [...new Set(Object.values(SET_UP_AT).map((s) => s.tool))];

const READS = ['onboarding-checklists.get'] as const;

const DONE_SEEN = new Map<string, Set<string>>();

export function HomeChecklist({ subAccountId, withAssistant = true }: { subAccountId: string; withAssistant?: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const checklist = useToolQuery('onboarding-checklists.get', {});
  const { may, probe } = useMay(SET_UP_TOOLS);
  const openAssistant = useOpenAssistant();
  const returningTo = useLocation({ select: (location) => location.state.onboardingStep });
  const skip = async (skipped: boolean) => {
    try {
      await api.change('onboarding-checklists.update', { skip: skipped });
      api.cache.invalidate(...READS);
      if (skipped) toast({ message: t('onboarding.home.hidden'), actionLabel: t('onboarding.home.show'), onAction: () => void skip(false) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const tick = async (stepId: string, done: boolean) => {
    try {
      await api.change('onboarding-checklists.update', { tick: { stepId, done } });
      api.cache.invalidate(...READS);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const list = checklist.data;
  const steps = (list?.steps ?? []).filter((s) => {
    const step = s.kind ? SET_UP_AT[s.kind] : undefined;
    return step === undefined || (mayShow(may, step.tool) && (!s.done || `setup-step-${s.id}` === returningTo));
  });
  const setupStep = (id: string) => ({ id: `setup-step-${id}`, completionRead: 'onboarding-checklists.get' as const });
  useSetupReturn(steps.map((s) => setupStep(s.id)));
  const openStep = useOpenSetupStep();
  useEffect(() => {
    if (list === undefined) return;
    const done = list.steps.filter((s) => s.done);
    const before = DONE_SEEN.get(subAccountId);
    if (before !== undefined) for (const s of done) if (!before.has(s.id)) track('checklist-step.completed', { step: s.kind ?? 'custom' });
    DONE_SEEN.set(subAccountId, new Set(done.map((s) => s.id)));
  }, [list, subAccountId]);
  if (!list?.visible || may === undefined || steps.length === 0 || (steps.every((s) => s.done) && !steps.some((s) => `setup-step-${s.id}` === returningTo))) return probe;
  return (
    <Card
      data-testid="home-checklist"
      className="max-sm:[&>header]:flex-wrap max-sm:[&>header]:gap-y-1 max-sm:[&>header]:py-2"
      title={
        <span className="inline-flex items-center gap-2">
          <Icon icon={ListChecks} size="sm" className="text-text-muted" />
          {t('onboarding.home.title')}
        </span>
      }
      actions={
        <span className="flex items-center gap-1">
          {withAssistant && openAssistant ? (
            <Button size="sm" variant="secondary" onClick={() => openAssistant({ firstRun: true })} data-testid="home-checklist-assistant">
              <Icon icon={Sparkles} size="sm" className="text-text-accent" />
              {t('onboarding.home.withAssistant')}
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            data-testid="home-checklist-hide"
            onClick={() => void skip(true)}
          >
            {t('onboarding.home.hide')}
          </Button>
        </span>
      }
    >
      {probe}
      <ul className="flex flex-col px-3 pb-2">
        {steps.map((s) => {
          const at = s.kind ? SET_UP_AT[s.kind]?.at : undefined;
          return (
            <li key={s.id} id={`setup-step-${s.id}`} tabIndex={-1} className="flex items-center gap-2 border-t border-border py-2 first:border-t-0" data-step={s.title} data-done={s.done}>
              {s.kind === null && mayShow(may, 'clients.update') ? (
                <Checkbox checked={s.done} onCheckedChange={(done) => void tick(s.id, done === true)} aria-label={s.title} data-testid="home-checklist-tick" />
              ) : (
                <Icon icon={s.done ? CircleCheck : Circle} size="sm" className={s.done ? 'text-success' : 'text-text-muted'} />
              )}
              <span className={s.done ? 'min-w-0 flex-1 text-body text-text-muted line-through' : 'min-w-0 flex-1 text-body text-text'}>{s.title}</span>
              {!s.done && at ? (
                <AppLink
                  href={`/s/${subAccountId}/${at}`}
                  onClick={(event) => {
                    track('checklist-step.opened', { step: s.kind ?? 'custom' });
                    openStep(setupStep(s.id))(event);
                  }}
                  className="shrink-0 text-small text-text-accent hover:underline"
                >
                  {t('onboarding.home.setUp')}
                </AppLink>
              ) : null}
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

interface DraftStep {
  key: string;
  id?: string;
  title: string;
  kind: string;
}

const NONE = 'none';

export function OnboardingChecklistSection() {
  const { t } = useApp();
  const brands = useToolQuery('brands.list', {});
  const [brandId, setBrandId] = useState<string | null>(null);
  const chosen = brandId ?? brands.data?.brands.find((b) => b.isDefault)?.id ?? brands.data?.brands[0]?.id ?? null;
  return (
    <div className="flex max-w-180 flex-col gap-4" data-testid="settings-onboarding-checklist">
      <SectionHeader
        title={t('settings.section.onboarding-checklist')}
        actions={
          (brands.data?.brands.length ?? 0) > 1 ? (
            <div className="w-48">
              <Select value={chosen ?? ''} onValueChange={setBrandId}>
                <SelectTrigger aria-label={t('onboarding.settings.brand')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {(brands.data?.brands ?? []).map((b) => (
                    <SelectItem key={b.id} value={b.id}>
                      {b.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          ) : undefined
        }
      />
      {chosen ? <BrandChecklist key={chosen} brandId={chosen} /> : <Loaded query={brands}>{() => null}</Loaded>}
    </div>
  );
}

let drafted = 0;
const draftKey = () => `draft-${++drafted}`;

function BrandChecklist({ brandId }: { brandId: string }) {
  const checklist = useToolQuery('onboarding-checklists.get', { brandId });
  return <Loaded query={checklist}>{(list) => <ChecklistEditor key={JSON.stringify(list.steps.map((s) => [s.id, s.title, s.kind])) + String(list.on)} brandId={brandId} list={list} />}</Loaded>;
}

function ChecklistEditor({ brandId, list }: { brandId: string; list: Checklist }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [on, setOn] = useState(list.on);
  const [steps, setSteps] = useState<DraftStep[]>(() => list.steps.map((s) => ({ key: s.id, id: s.id, title: s.title, kind: s.kind ?? NONE })));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const dirty = on !== list.on || JSON.stringify(steps.map((s) => [s.id ?? null, s.title, s.kind])) !== JSON.stringify(list.steps.map((s) => [s.id, s.title, s.kind ?? NONE]));

  const edit = (key: string, patch: Partial<DraftStep>) => setSteps((all) => all.map((s) => (s.key === key ? { ...s, ...patch } : s)));
  const move = (index: number, by: -1 | 1) =>
    setSteps((all) => {
      const next = [...all];
      const [step] = next.splice(index, 1);
      if (step) next.splice(index + by, 0, step);
      return next;
    });

  const save = async () => {
    setBusy(true);
    setError(null);
    await change({
      tool: 'onboarding-checklists.update',
      input: { brandId, on, steps: steps.map((s) => ({ ...(s.id ? { id: s.id } : {}), title: s.title.trim(), ...(s.kind === NONE ? {} : { kind: s.kind }) })) },
      refresh: READS,
      done: () => t('onboarding.settings.saved'),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
  };

  return (
    <>
      <Card>
        <label className="flex items-center justify-between gap-3 px-3 py-3 text-body text-text">
          <span className="text-body-medium">{t('onboarding.settings.on')}</span>
          <Switch checked={on} onCheckedChange={setOn} aria-label={t('onboarding.settings.on')} data-testid="checklist-on" />
        </label>
      </Card>
      <Card title={t('onboarding.settings.steps')} data-testid="checklist-steps">
        <ol className="flex flex-col">
          {steps.map((s, i) => (
            <li key={s.key} className="flex flex-col gap-2 border-t border-border px-3 py-3 first:border-t-0 sm:flex-row sm:items-end" data-step={s.title}>
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <Label htmlFor={`step-title-${s.key}`}>{t('onboarding.settings.stepTitle', { n: String(i + 1) })}</Label>
                <Input id={`step-title-${s.key}`} value={s.title} onChange={(e) => edit(s.key, { title: e.target.value })} />
              </div>
              <div className="flex flex-col gap-1 sm:w-56">
                <Label htmlFor={`step-kind-${s.key}`}>{t('onboarding.settings.ticks')}</Label>
                <Select value={s.kind} onValueChange={(kind) => edit(s.key, { kind })}>
                  <SelectTrigger id={`step-kind-${s.key}`}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE}>{t('onboarding.kind.none')}</SelectItem>
                    {KINDS.map((k) => (
                      <SelectItem key={k} value={k}>
                        {t(`onboarding.kind.${k}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="flex gap-1">
                <Button size="sm" variant="ghost" disabled={i === 0} onClick={() => move(i, -1)} aria-label={t('onboarding.settings.up', { title: s.title })}>
                  <Icon icon={ArrowUp} size="sm" />
                </Button>
                <Button size="sm" variant="ghost" disabled={i === steps.length - 1} onClick={() => move(i, 1)} aria-label={t('onboarding.settings.down', { title: s.title })}>
                  <Icon icon={ArrowDown} size="sm" />
                </Button>
                <Button size="sm" variant="ghost" onClick={() => setSteps((all) => all.filter((x) => x.key !== s.key))} aria-label={t('onboarding.settings.remove', { title: s.title })}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </div>
            </li>
          ))}
        </ol>
        <div className="border-t border-border px-3 py-2">
          <Button size="sm" variant="ghost" onClick={() => setSteps((all) => [...all, { key: draftKey(), title: '', kind: NONE }])} data-testid="checklist-add">
            <Icon icon={Plus} size="sm" />
            {t('onboarding.settings.add')}
          </Button>
        </div>
      </Card>
      {error ? <Notice tone="danger" title={error.message} /> : null}
      <div className="flex gap-2">
        <Button variant="primary" disabled={!dirty || busy || steps.some((s) => !s.title.trim())} onClick={() => void save()} data-testid="checklist-save">
          {t('onboarding.settings.save')}
        </Button>
      </div>
    </>
  );
}
