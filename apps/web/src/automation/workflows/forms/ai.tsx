// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useState } from 'react';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { newKey } from '../steps.ts';
import type { Branch } from '../types.ts';
import { changeQuestion, filled, useConfirm } from '../confirm.tsx';
import { Choice, ContactFieldPicker, Field, num, NumberField, obj, str, SwitchRow, TextField, type FormProps } from './fields.tsx';

const AI_TASKS = ['write', 'summarise', 'translate', 'classify', 'extract', 'decide', 'agent', 'media'] as const;
type Task = (typeof AI_TASKS)[number];
const AI_TARGETS = ['note', 'field'] as const;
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
  const agents = useToolQuery('live-ai-agents.list', task === 'agent' ? { limit: 200 } : null).data?.agents ?? [];
  const target = str(step['writeTo']);
  const [choosingField, setChoosingField] = useState(false);
  const where = target !== 'note' && target !== '' ? 'field' : choosingField ? 'field' : 'note';
  const agent = obj(step['agent']);
  const media = obj(step['media']);
  const branches = step.branches ?? [];
  const confirm = useConfirm();
  const pick = async (next: Task) => {
    const change: Record<string, unknown> = { task: next };
    if (next !== 'extract') change['fields'] = undefined;
    if (next !== 'agent') change['agent'] = undefined;
    if (next !== 'media') change['media'] = undefined;
    if (next !== task && Object.keys(change).some((key) => change[key] === undefined && filled(step[key])) && !(await confirm.ask(changeQuestion(definition, t('automation.confirm.ai.title'), [], t, format.list)))) return;
    if (next === 'agent') change['agent'] = { tools: [], mcpServerIds: [], webSearch: false, skillIds: [], maxToolCalls: 20 };
    if (next === 'media') change['media'] = { mode: 'image' };
    if (next === 'decide' && !branches.some((b) => !FIXED.includes(b.id.toLowerCase()))) {
      change['branches'] = [
        { id: 'choice-1', name: '', next: null },
        { id: 'choice-2', name: '', next: null },
        { id: 'unsure', name: t('automation.panel.ai.unsure'), next: step.next ?? null },
      ];
      change['next'] = undefined;
    }
    set(change, false);
  };
  return (
    <>
      {confirm.dialog}
      <Choice label={t('automation.panel.aiTask')} value={task} options={AI_TASKS} disabled={readOnly} words={(v) => t(`automation.panel.ai.task.${v}` as MessageKey)} onChange={(v) => void pick(v)} />
      {task === 'agent' ? (
        <>
          <Field label={t('automation.panel.ai.agent')}>
            {(id) => (
              <Select value={str(agent['liveAgentId']) || 'none'} disabled={readOnly} onValueChange={(v) => set({ agent: { ...agent, liveAgentId: v === 'none' ? undefined : v } }, false)}>
                <SelectTrigger id={id} aria-label={t('automation.panel.ai.agent')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="none">{t('automation.panel.ai.noAgent')}</SelectItem>
                  {agents.map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
          </Field>
          <NumberField label={t('automation.panel.ai.maxToolCalls')} min={1} value={num(agent['maxToolCalls']) ?? 20} readOnly={readOnly} onChange={(n) => set({ agent: { ...agent, maxToolCalls: Math.max(1, n ?? 20) } })} />
          <SwitchRow label={t('automation.panel.ai.webSearch')} checked={agent['webSearch'] === true} disabled={readOnly} onChange={(on) => set({ agent: { ...agent, webSearch: on } }, false)} />
        </>
      ) : null}
      {task === 'media' ? (
        <>
          <Choice label={t('automation.panel.ai.media')} value={(MEDIA as readonly string[]).includes(str(media['mode'])) ? (str(media['mode']) as (typeof MEDIA)[number]) : 'image'} options={MEDIA} disabled={readOnly} words={(m) => t(`automation.panel.ai.mediaMode.${m}` as MessageKey)} onChange={(mode) => set({ media: { mode, ...(mode === 'video' ? { seconds: num(media['seconds']) ?? 8 } : {}) } }, false)} />
          {media['mode'] === 'video' ? <NumberField label={t('automation.panel.ai.seconds')} min={1} value={num(media['seconds'])} readOnly={readOnly} onChange={(seconds) => set({ media: { ...media, seconds: seconds === undefined ? undefined : Math.max(1, seconds) } })} /> : null}
        </>
      ) : null}
      <TextField label={t('automation.panel.aiPrompt')} value={str(step['prompt'])} multiline readOnly={readOnly} onChange={(prompt, soon) => set({ prompt }, soon)} />
      {task !== 'write' && task !== 'agent' ? <TextField label={t('automation.panel.aiSource')} value={str(step['source'])} placeholder={t('automation.panel.aiSourceHint')} readOnly={readOnly} onChange={(source, soon) => set({ source }, soon)} /> : null}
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
