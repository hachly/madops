// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Combobox, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useId } from 'react';
import { useBootSession } from '../../../api/boot.ts';
import { useApi, useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { contactKind } from '../../../records/kinds.ts';
import { useKindConfigs } from '../../../records/page/links.tsx';
import { allFields } from '../../../records/values.tsx';
import { caretAfter, MergeFieldPicker, textBox, withMergeFieldAt } from '../../../shared/merge-fields.tsx';
import { ListedPickers, WORKFLOWS } from '../../../shared/listed-picker.tsx';
import { PeoplePicker, PersonPicker } from '../../../shared/people.tsx';
import { TagsPicker } from '../../../shared/tag-picker.tsx';
import { Choice, Field, ids, num, obj, str, SwitchRow, TextField, type FormProps } from './fields.tsx';
import { linkedOf, TargetPicker } from './target.tsx';

export function TagsForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const remove = step['action'] === 'remove';
  return (
    <>
      <Field label={t('automation.panel.tags')}>
        {(id) => <TagsPicker id={id} value={ids(step['tags'])} creatable={!remove} disabled={readOnly} text={{ label: t('automation.panel.tags') }} onChange={(tags) => set({ tags }, false)} />}
      </Field>
      <TargetPicker value={step['target']} readOnly={readOnly} onChange={(target) => set({ target }, false)} />
    </>
  );
}

export function NoteForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  return (
    <>
      <TextField label={t('automation.panel.noteBody')} value={str(step['body'])} multiline write="note-write-ai" place={{ kind: 'note' }} readOnly={readOnly} onChange={(body, soon) => set({ body }, soon)} />
      <TargetPicker value={step['target']} readOnly={readOnly} onChange={(target) => set({ target }, false)} />
    </>
  );
}

const WHO = ['owner', 'user', 'turns'] as const;
type Who = (typeof WHO)[number];

function Assignee({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const { session } = useApi();
  const v = obj(step['assignee']);
  const who: Who = typeof v['userId'] === 'string' ? 'user' : Array.isArray(v['turns']) ? 'turns' : 'owner';
  const otherwise = str(step['otherwise']) || null;
  return (
    <>
      <Choice
        label={t('automation.panel.assignee.who')}
        value={who}
        options={WHO}
        disabled={readOnly}
        words={(w) => t(`automation.panel.assignee.${w}` as MessageKey)}
        onChange={(w) => set(w === 'owner' ? { assignee: 'owner', otherwise: session.userId } : { assignee: w === 'user' ? { userId: '' } : { turns: [] }, otherwise: undefined }, false)}
      />
      {who === 'user' ? (
        <Field label={t('automation.panel.assignee.user')}>
          {(id) => <PersonPicker id={id} label={t('automation.panel.assignee.user')} value={str(v['userId']) || null} disabled={readOnly} onChange={(userId) => set({ assignee: userId ? { userId } : { userId: '' } }, false)} />}
        </Field>
      ) : null}
      {who === 'turns' ? (
        <Field label={t('automation.panel.assignee.turnsLabel')}>{(id) => <PeoplePicker id={id} label={t('automation.panel.assignee.turnsLabel')} value={ids(v['turns'])} disabled={readOnly} onChange={(turns) => set({ assignee: { turns } }, false)} />}</Field>
      ) : null}
      {who === 'owner' ? (
        <Field label={t('automation.panel.assignee.otherwise')}>
          {(id) => (
            <PersonPicker
              id={id}
              label={t('automation.panel.assignee.otherwise')}
              value={otherwise}
              placeholder={t('automation.panel.assignee.otherwiseNone')}
              clearable
              disabled={readOnly}
              onChange={(userId) => set({ otherwise: userId ?? undefined }, false)}
            />
          )}
        </Field>
      ) : null}
      {who === 'owner' && !otherwise ? <Notice tone="warning" title={t('automation.panel.assignee.noOwnerWarning')} data-testid="task-no-owner-warning" /> : null}
    </>
  );
}

const DUE_UNITS = ['minutes', 'hours', 'days'] as const;

export function TaskForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const due = obj(step['dueIn']);
  const unit = (DUE_UNITS as readonly string[]).includes(str(due['unit'])) ? (str(due['unit']) as (typeof DUE_UNITS)[number]) : 'days';
  const amount = num(due['amount']);
  return (
    <>
      <TextField label={t('automation.panel.taskTitle')} value={str(step['title'])} readOnly={readOnly} onChange={(title, soon) => set({ title }, soon)} />
      <TextField label={t('automation.panel.description')} value={str(step['description'])} multiline readOnly={readOnly} onChange={(description, soon) => set({ description }, soon)} />
      <Assignee step={step} set={set} readOnly={readOnly} />
      <div className="grid grid-cols-2 gap-2">
        <Field label={t('automation.panel.dueIn', { unit: t(`automation.unit.${unit}` as MessageKey) })}>
          {(id) => <Input id={id} type="number" min={0} value={amount ?? ''} readOnly={readOnly} onChange={(e) => set(e.target.value === '' ? { dueIn: undefined } : { dueIn: { amount: Math.max(0, Math.trunc(Number(e.target.value))), unit } })} />}
        </Field>
        <Choice label={t('automation.panel.unit')} value={unit} options={DUE_UNITS} disabled={readOnly} words={(u) => t(`automation.unit.${u}` as MessageKey)} onChange={(u) => set({ dueIn: { amount: amount ?? 1, unit: u } }, false)} />
      </div>
    </>
  );
}

export function ManualActionForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  return (
    <>
      {step['action'] === 'sms' ? <TextField label={t('automation.panel.message')} value={str(step['message'])} multiline write="manual-write-ai" place={{ kind: 'sms' }} readOnly={readOnly} onChange={(message, soon) => set({ message }, soon)} /> : null}
      <Field label={t('automation.panel.manualAssignee')}>
        {(id) => (
          <PersonPicker
            id={id}
            value={str(obj(step['assignee'])['userId']) || null}
            onChange={(userId) => set({ assignee: userId === null ? undefined : { userId } }, false)}
            label={t('automation.panel.manualAssignee')}
            placeholder={t('automation.panel.manualOwner')}
            clearable
            disabled={readOnly}
          />
        )}
      </Field>
    </>
  );
}

export function NotifyForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const to = Array.isArray(step['to']) ? (step['to'] as unknown[]) : [];
  const owner = to.includes('owner');
  const followers = to.includes('followers');
  const users = to.flatMap((r) => (typeof obj(r)['userId'] === 'string' ? [str(obj(r)['userId'])] : []));
  const write = (next: { owner?: boolean; followers?: boolean; users?: string[] }) => {
    const list: unknown[] = [];
    if (next.owner ?? owner) list.push('owner');
    if (next.followers ?? followers) list.push('followers');
    for (const userId of next.users ?? users) list.push({ userId });
    set({ to: list }, false);
  };
  return (
    <>
      <fieldset className="flex flex-col gap-2" data-testid="notify-recipients">
        <legend className="text-small-medium text-text">{t('automation.panel.notify.to')}</legend>
        <SwitchRow label={t('automation.panel.notify.owner')} checked={owner} disabled={readOnly} onChange={(on) => write({ owner: on })} />
        <SwitchRow label={t('automation.panel.notify.followers')} checked={followers} disabled={readOnly} onChange={(on) => write({ followers: on })} />
        <Field label={t('automation.panel.notify.users')}>{(id) => <PeoplePicker id={id} label={t('automation.panel.notify.users')} value={users} disabled={readOnly} onChange={(next) => write({ users: next })} />}</Field>
        {to.length === 0 ? <p className="text-caption text-danger">{t('automation.panel.notify.none')}</p> : null}
      </fieldset>
      <TextField label={t('automation.panel.notifyTitle')} value={str(step['title'])} readOnly={readOnly} onChange={(title, soon) => set({ title }, soon)} />
      <TextField label={t('automation.panel.message')} value={str(step['body'])} multiline readOnly={readOnly} onChange={(body, soon) => set({ body: body === '' ? undefined : body }, soon)} />
      <SwitchRow label={t('automation.panel.notify.sms')} checked={step['sms'] === true} disabled={readOnly} onChange={(on) => set({ sms: on ? true : undefined }, false)} />
    </>
  );
}

const OPS = ['set', 'clear', 'copy'] as const;
const COUNTING_OPS = ['set', 'plus', 'take', 'clear', 'copy'] as const;
const written = (value: unknown): string => (typeof value === 'number' ? String(value) : str(value));
interface Change {
  field: string;
  op: string;
  value?: unknown;
  from?: string | undefined;
}

export function UpdateForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const baseId = useId();
  const kindOf = useKindConfigs();
  const linkedKind = linkedOf(step['target'])?.kind;
  const kind = (linkedKind ? kindOf(linkedKind) : null) ?? contactKind;
  const custom = useToolQuery('custom-fields.list', { kind: kind.kind }).data?.fields;
  const fields = allFields(kind, custom ?? [])
    .filter((ref) => ref.source === 'custom' || ref.field.editable)
    .map((ref) => ({ id: ref.field.key, label: ref.source === 'standard' ? t(ref.field.label) : ref.field.name, counts: ['number', 'money'].includes(ref.field.type) }));
  const counts = (key: string) => fields.some((f) => f.id === key && f.counts);
  const changes = (Array.isArray(step['changes']) ? step['changes'] : []) as Change[];
  const write = (next: Change[], soon = false) => set({ changes: next }, soon);
  const at = (i: number, change: Partial<Change>, soon = false) => write(changes.map((c, n) => (n === i ? { ...c, ...change } : c)), soon);
  const fieldPick = (label: string, value: string, onPick: (key: string) => void) => (
    <Combobox
      options={fields}
      value={value || null}
      {...(custom ? { valueLabel: t('automation.trigger.gone') } : {})}
      disabled={readOnly}
      onValueChange={(key) => (key ? onPick(key) : undefined)}
      text={{ label, placeholder: t('automation.panel.cond.pickField'), search: t('automation.panel.cond.searchFields'), empty: t('automation.panel.cond.noFields') }}
    />
  );
  return (
    <>
      <TargetPicker value={step['target']} readOnly={readOnly} onChange={(target) => set({ target }, false)} />
      <div className="flex flex-col gap-2" data-testid="update-changes">
        {changes.map((change, i) => {
          const taken = change.op === 'add' && written(change.value).startsWith('-');
          const op = change.op === 'add' ? (taken ? 'take' : 'plus') : (OPS as readonly string[]).includes(change.op) ? change.op : 'set';
          const value = taken ? written(change.value).slice(1) : written(change.value);
          const setValue = (next: string, soon = false) => at(i, { value: `${taken ? '-' : ''}${next}` }, soon);
          return (
            <div key={i} className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-2" data-testid="update-change">
              <div className="flex items-center gap-2">
                <div className="min-w-0 flex-1">{fieldPick(t('automation.panel.field'), change.field, (field) => at(i, change.op === 'add' && !counts(field) ? { field, op: 'set', value: '' } : { field }))}</div>
                {!readOnly && changes.length > 1 ? (
                  <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.update.remove')} onClick={() => write(changes.filter((_, n) => n !== i))}>
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                ) : null}
              </div>
              <Select value={op} disabled={readOnly} onValueChange={(next) => at(i, next === 'clear' ? { op: next, value: undefined, from: undefined } : next === 'copy' ? { op: next, value: undefined, from: change.from ?? '' } : next === 'set' ? { op: next, from: undefined, value } : { op: 'add', from: undefined, value: `${next === 'take' ? '-' : ''}${value || 1}` })}>
                <SelectTrigger className="bg-surface" aria-label={t('automation.panel.update.op')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {(counts(change.field) || change.op === 'add' ? COUNTING_OPS : OPS).map((o) => (
                    <SelectItem key={o} value={o}>
                      {t(`automation.panel.update.${o}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {op !== 'clear' && op !== 'copy' ? (
                <>
                  <Input id={`${baseId}-value-${i}`} aria-label={t('automation.panel.value')} value={value} readOnly={readOnly} onChange={(e) => setValue(e.target.value, true)} />
                  {!readOnly ? (
                    <MergeFieldPicker
                      onPick={(field) => {
                        const box = textBox(`${baseId}-value-${i}`);
                        const put = withMergeFieldAt(value, field, box);
                        setValue(put.text);
                        caretAfter(box, put.caret);
                      }}
                    />
                  ) : null}
                </>
              ) : null}
              {op === 'copy' ? fieldPick(t('automation.panel.update.from'), str(change.from), (from) => at(i, { from })) : null}
            </div>
          );
        })}
        {!readOnly ? (
          <Button size="sm" variant="secondary" className="self-start" onClick={() => write([...changes, { field: '', op: 'set', value: '' }])} data-testid="update-add">
            <Icon icon={Plus} size="sm" />
            {t('automation.panel.update.add')}
          </Button>
        ) : null}
      </div>
    </>
  );
}

const ASSIGN = ['owner', 'clear-owner', 'add-followers', 'remove-followers'] as const;
const ASSIGN_WORDS = {
  owner: 'automation.panel.assign.owner',
  'clear-owner': 'automation.panel.assign.clear-owner',
  'add-followers': 'automation.panel.assign.add-followers',
  'remove-followers': 'automation.panel.assign.remove-followers',
} as const satisfies Record<(typeof ASSIGN)[number], MessageKey>;

export function AssignForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const action = (ASSIGN as readonly string[]).includes(str(step['action'])) ? (str(step['action']) as (typeof ASSIGN)[number]) : 'owner';
  const users = ids(step['userIds']);
  return (
    <>
      <Choice
        label={t('automation.panel.assign.action')}
        value={action}
        options={ASSIGN}
        disabled={readOnly}
        words={(a) => t(ASSIGN_WORDS[a])}
        onChange={(a) => set({ action: a, ...(a === 'clear-owner' ? { userIds: undefined, keepExisting: undefined } : {}) }, false)}
      />
      {action !== 'clear-owner' ? (
        <Field label={t(action === 'owner' ? 'automation.panel.assignTo' : 'automation.panel.presets.followers')}>
          {(id) => <PeoplePicker id={id} label={t(action === 'owner' ? 'automation.panel.assignTo' : 'automation.panel.presets.followers')} value={users} disabled={readOnly} onChange={(next) => set({ userIds: next }, false)} />}
        </Field>
      ) : null}
      {action === 'owner' && users.length > 1 ? <p className="text-caption text-text-muted">{t('automation.panel.assign.inTurn')}</p> : null}
      {action === 'owner' ? <SwitchRow label={t('automation.panel.assign.keep')} checked={step['keepExisting'] === true} disabled={readOnly} onChange={(on) => set({ keepExisting: on }, false)} /> : null}
    </>
  );
}

const WORKFLOW_ACTIONS = ['add', 'remove', 'remove-from-all-others'] as const;
const WORKFLOW_ACTION_WORDS = {
  add: 'automation.panel.workflowActions.add',
  remove: 'automation.panel.workflowActions.remove',
  'remove-from-all-others': 'automation.panel.workflowActions.remove-from-all-others',
} as const satisfies Record<(typeof WORKFLOW_ACTIONS)[number], MessageKey>;

export function WorkflowForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const action = (WORKFLOW_ACTIONS as readonly string[]).includes(str(step['action'])) ? (str(step['action']) as (typeof WORKFLOW_ACTIONS)[number]) : 'add';
  return (
    <>
      <Choice
        label={t('automation.panel.workflowAction')}
        value={action}
        options={WORKFLOW_ACTIONS}
        disabled={readOnly}
        words={(a) => t(WORKFLOW_ACTION_WORDS[a])}
        onChange={(a) => set({ action: a, ...(a === 'remove-from-all-others' ? { workflowIds: undefined } : {}) }, false)}
      />
      {action !== 'remove-from-all-others' ? (
        <Field label={t('automation.panel.workflows')}>
          {(id) => <ListedPickers of={WORKFLOWS} id={id} label={t('automation.panel.workflows')} placeholder={t('automation.panel.addWorkflow')} value={ids(step['workflowIds'])} disabled={readOnly} onChange={(workflowIds) => set({ workflowIds }, false)} />}
        </Field>
      ) : null}
      <TargetPicker value={step['target']} readOnly={readOnly} onChange={(target) => set({ target }, false)} />
    </>
  );
}

export function DeleteForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  return (
    <>
      <p className="text-body text-text-secondary">{t(linkedOf(step['target']) ? 'automation.panel.target.deleteSays' : 'automation.panel.deleteSays')}</p>
      <TargetPicker value={step['target']} readOnly={readOnly} onChange={(target) => set({ target }, false)} />
    </>
  );
}

export function CopyContactForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const { data, error } = useBootSession();
  const label = t('automation.copyContact.destination');
  if (error && !data) return <Notice tone="danger" title={label} description={error.message} />;
  const options = (data?.subAccounts ?? []).map(({ id, name }) => ({ id, label: name }));
  return (
    <Field label={label}>
      {(id) => (
        <Combobox
          id={id}
          options={options}
          value={typeof step['toSubAccountId'] === 'string' ? step['toSubAccountId'] || null : null}
          disabled={readOnly || !data}
          onValueChange={(toSubAccountId) => { if (toSubAccountId) set({ toSubAccountId }, false); }}
          text={{ label, placeholder: t('automation.panel.choose'), search: t('automation.copyContact.search'), empty: t('automation.copyContact.empty') }}
        />
      )}
    </Field>
  );
}
