// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../../app-context.tsx';
import { useAiPrice } from '../../../shared/ai-price.ts';
import type { MessageKey } from '../../../i18n/translator.ts';
import { AGENTS, ListedPicker } from '../../../shared/listed-picker.tsx';
import { newKey } from '../steps.ts';
import type { Branch } from '../types.ts';
import { changeQuestion, filled, stepsGoneWith, useConfirm } from '../confirm.tsx';
import { Choice, ContactFieldPicker, Field, num, NumberField, obj, str, SwitchRow, TextField, type FormProps } from './fields.tsx';

const AI_TASKS = ['write', 'summarise', 'translate', 'classify', 'extract', 'decide', 'agent', 'media'] as const;
type Task = (typeof AI_TASKS)[number];
const AI_TARGETS = ['note', 'field'] as const;
const READS = ['latest-message', 'latest-conversation', 'record', 'other'] as const;
const READS_NOTHING: readonly Task[] = ['write', 'agent', 'media'];
const FIELD_TYPES = ['text', 'number', 'date', 'money'] as const;
const MEDIA = ['image', 'video', 'describe'] as const;
const FIXED = ['success', 'failure', 'unsure'];

interface Extracted {
  name: string;
  type: string;
  writeTo?: string | undefined;
}

function Choices({ branches, set, onRemoveBranch, readOnly }: { branches: Branch[]; set: FormProps['set']; onRemoveBranch: FormProps['onRemoveBranch']; readOnly: boolean }) {
  const { t } = useApp();
  const named = branches.filter((b) => !FIXED.includes(b.id.toLowerCase()));
  const write = (next: Branch[], soon = false) => {
    const unsure = branches.find((b) => b.id === 'unsure') ?? { id: 'unsure', name: t('automation.panel.ai.unsure'), next: null };
    set({ branches: [...next, unsure] }, soon);
  };
  return (
    <fieldset className="flex flex-col gap-2" data-testid="ai-choices">
      <legend className="text-small-medium text-text">{t('automation.panel.ai.choices')}</legend>
      {named.map((b) => (
        <div key={b.id} className="flex items-center gap-2">
          <Input aria-label={t('automation.panel.ai.choice')} value={b.name ?? ''} placeholder={b.id} readOnly={readOnly} onChange={(e) => write(named.map((x) => (x.id === b.id ? { ...x, name: e.target.value } : x)), true)} />
          {!readOnly && named.length > 1 ? (
            <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.ai.removeChoice')} onClick={() => onRemoveBranch(b.id)}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          ) : null}
        </div>
      ))}
      {!readOnly ? (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => write([...named, { id: newKey('choice', new Set(branches.map((x) => x.id))), name: '', next: null }])} data-testid="ai-add-choice">
          <Icon icon={Plus} size="sm" />
          {t('automation.panel.ai.addChoice')}
        </Button>
      ) : null}
    </fieldset>
  );
}

function ExtractFields({ value, onChange, readOnly }: { value: Extracted[]; onChange: (fields: Extracted[], soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const at = (i: number, change: Partial<Extracted>, soon = false) => onChange(value.map((f, n) => (n === i ? { ...f, ...change } : f)), soon);
  return (
    <fieldset className="flex flex-col gap-2" data-testid="ai-extract">
      <legend className="text-small-medium text-text">{t('automation.panel.ai.extract')}</legend>
      {value.map((f, i) => (
        <div key={i} className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-2">
          <div className="flex items-center gap-2">
            <Input aria-label={t('automation.panel.ai.detail')} placeholder={t('automation.panel.ai.detail')} value={f.name} readOnly={readOnly} onChange={(e) => at(i, { name: e.target.value }, true)} />
            <Select value={(FIELD_TYPES as readonly string[]).includes(f.type) ? f.type : 'text'} disabled={readOnly} onValueChange={(type) => at(i, { type })}>
              <SelectTrigger className="w-32 bg-surface" aria-label={t('automation.panel.ai.detailType')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {FIELD_TYPES.map((x) => (
                  <SelectItem key={x} value={x}>
                    {t(`automation.panel.ai.type.${x}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {!readOnly ? (
              <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.ai.removeDetail')} onClick={() => onChange(value.filter((_, n) => n !== i))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
          </div>
          <Input aria-label={t('automation.panel.ai.detailWriteTo')} placeholder={t('automation.panel.ai.detailWriteTo')} value={f.writeTo ?? ''} readOnly={readOnly} onChange={(e) => at(i, { writeTo: e.target.value === '' ? undefined : e.target.value }, true)} />
        </div>
      ))}
      {!readOnly ? (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => onChange([...value, { name: '', type: 'text' }])} data-testid="ai-add-detail">
          <Icon icon={Plus} size="sm" />
          {t('automation.panel.ai.addDetail')}
        </Button>
      ) : null}
    </fieldset>
  );
}

export function AiForm({ step, definition, set, readOnly, onRemoveBranch }: FormProps) {
  const { t, format } = useApp();
  const task: Task = (AI_TASKS as readonly string[]).includes(str(step['task'])) ? (str(step['task']) as Task) : 'write';
  const target = str(step['writeTo']);
  const [choosingField, setChoosingField] = useState(false);
  const where = target !== 'note' && target !== '' ? 'field' : choosingField ? 'field' : 'note';
  const source = str(step['source']);
  const [typing, setTyping] = useState(false);
  const branches = step.branches ?? [];
  const decides = task === 'decide' || (task === 'classify' && branches.some((b) => !FIXED.includes(b.id.toLowerCase())));
  const reads = typing ? 'other' : source === '' ? (decides ? 'latest-conversation' : 'record') : (READS.find((r) => r === source) ?? 'other');
  const agent = obj(step['agent']);
  const media = obj(step['media']);
  const seconds = Math.min(15, Math.max(3, num(media['seconds']) ?? 8));
  const making = task !== 'media' || media['mode'] === 'describe' ? null : media['mode'] === 'video' ? 'videoSecond' : 'picture';
  const price = useAiPrice(making)(making === 'videoSecond' ? seconds : 1);
  const confirm = useConfirm();
  const pick = async (next: Task) => {
    const change: Record<string, unknown> = { task: next };
    if (next !== 'extract') change['fields'] = undefined;
    if (next !== 'agent') change['agent'] = change['approvals'] = undefined;
    if (next !== 'media') change['media'] = undefined;
    if (!READS_NOTHING.includes(next) && next !== 'decide' && source === '') change['source'] = 'latest-message';
    const choices = next === 'decide' ? [] : branches.filter((b) => !FIXED.includes(b.id.toLowerCase()));
    const gone = stepsGoneWith(definition, step.id, choices.map((b) => b.id));
    if (next !== task && (gone.length > 0 || Object.keys(change).some((key) => change[key] === undefined && filled(step[key]))) && !(await confirm.ask(changeQuestion(definition, t('automation.confirm.ai.title'), gone, t, format.list)))) return;
    if (next === 'agent') Object.assign(change, { agent: { tools: [], mcpServerIds: [], skillIds: [], maxToolCalls: 100 }, approvals: 'at-once' });
    if (next === 'media') change['media'] = { mode: 'image' };
    if (next === 'decide' && !branches.some((b) => !FIXED.includes(b.id.toLowerCase()))) {
      change['branches'] = [
        { id: 'choice-1', name: '', next: null },
        { id: 'choice-2', name: '', next: null },
        { id: 'unsure', name: t('automation.panel.ai.unsure'), next: step.next ?? null },
      ];
      change['next'] = undefined;
    }
    const last = choices.pop();
    if (!last) return set(change, false);
    for (const choice of choices) onRemoveBranch(choice.id, undefined, true);
    onRemoveBranch(last.id, { ...change, branches: undefined, next: branches.find((b) => b.id === 'unsure')?.next ?? null }, true);
  };
  return (
    <>
      {confirm.dialog}
      <Choice label={t('automation.panel.aiTask')} value={task} options={AI_TASKS} disabled={readOnly} words={(v) => t(`automation.panel.ai.task.${v}` as MessageKey)} onChange={(v) => void pick(v)} />
      {task === 'agent' ? (
        <>
          <Field label={t('automation.panel.ai.agent')}>
            {(id) => <ListedPicker of={AGENTS} id={id} label={t('automation.panel.ai.agent')} value={str(agent['liveAgentId']) || null} none={t('automation.panel.ai.noAgent')} disabled={readOnly} onChange={(liveAgentId) => set({ agent: { ...agent, liveAgentId: liveAgentId ?? undefined } }, false)} />}
          </Field>
          <NumberField label={t('automation.panel.ai.maxToolCalls')} min={1} value={num(agent['maxToolCalls']) ?? 100} readOnly={readOnly} onChange={(n) => set({ agent: { ...agent, maxToolCalls: Math.max(1, n ?? 100) } })} />
          <Choice label={t('assistants.approvals')} value={step['approvals'] === 'at-once' ? 'at-once' : 'ask'} options={['at-once', 'ask']} disabled={readOnly} hint={t(step['approvals'] === 'at-once' ? 'assistants.autoHint' : 'assistants.askHint')} words={(v) => t(v === 'ask' ? 'assistant.mode.ask' : 'assistant.mode.auto')} onChange={(approvals) => set({ approvals }, false)} />
        </>
      ) : null}
      {task === 'media' ? (
        <>
          <Choice label={t('automation.panel.ai.media')} value={(MEDIA as readonly string[]).includes(str(media['mode'])) ? (str(media['mode']) as (typeof MEDIA)[number]) : 'image'} options={MEDIA} disabled={readOnly} {...(price === null ? {} : { hint: t('automation.panel.ai.mediaPrice', { price }) })} words={(m) => t(`automation.panel.ai.mediaMode.${m}` as MessageKey)} onChange={(mode) => set({ media: { mode, ...(mode === 'video' ? { seconds: num(media['seconds']) ?? 8 } : {}) } }, false)} />
          {media['mode'] === 'video' ? <NumberField label={t('automation.panel.ai.seconds')} min={3} max={15} value={num(media['seconds'])} readOnly={readOnly} onChange={(seconds) => set({ media: { ...media, seconds: seconds === undefined ? undefined : Math.min(15, Math.max(1, seconds)) } })} /> : null}
        </>
      ) : null}
      <TextField label={t('automation.panel.aiPrompt')} value={str(step['prompt'])} multiline readOnly={readOnly} onChange={(prompt, soon) => set({ prompt }, soon)} />
      {!READS_NOTHING.includes(task) ? (
        <Choice
          label={t('automation.panel.aiSource')}
          value={reads}
          options={READS}
          disabled={readOnly}
          words={(v) => t(`automation.panel.ai.reads.${v}` as MessageKey)}
          onChange={(v) => {
            setTyping(v === 'other');
            if (v !== 'other') set({ source: v }, false);
          }}
        />
      ) : null}
      {task === 'media' || (reads === 'other' && !READS_NOTHING.includes(task)) ? <TextField label={t('automation.panel.ai.text')} value={(READS as readonly string[]).includes(source) ? '' : source} readOnly={readOnly} onChange={(next, soon) => set({ source: next }, soon)} /> : null}
      {task === 'extract' ? <ExtractFields value={(Array.isArray(step['fields']) ? step['fields'] : []) as Extracted[]} readOnly={readOnly} onChange={(fields, soon) => set({ fields }, soon)} /> : null}
      {task === 'decide' ? <Choices branches={branches} set={set} onRemoveBranch={onRemoveBranch} readOnly={readOnly} /> : null}
      {task !== 'decide' && task !== 'extract' ? (
        <>
          <Choice
            label={t('automation.panel.aiWriteTo')}
            value={where}
            options={AI_TARGETS}
            disabled={readOnly}
            words={(v) => t(`automation.aiTarget.${v}` as MessageKey)}
            onChange={(v) => {
              setChoosingField(v === 'field');
              if (v === 'note') set({ writeTo: 'note' }, false);
            }}
          />
          {where === 'field' ? <ContactFieldPicker label={t('automation.panel.aiField')} value={target === 'note' ? '' : target} readOnly={readOnly} onChange={(writeTo) => set({ writeTo: writeTo ?? 'note' }, false)} /> : null}
        </>
      ) : null}
      <SwitchRow label={t('automation.panel.ai.memory')} checked={step['memory'] === true} disabled={readOnly} onChange={(on) => set({ memory: on }, false)} />
    </>
  );
}
