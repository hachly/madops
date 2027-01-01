// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Button,
  Dialog,
  DialogContent,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  MenuTrigger,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tag,
  tagColours,
} from '@mados/ui';
import { Plus } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { needsValue, opportunityKind } from '../records/kinds.ts';
import { DAY_COUNTS, EMPTY_FILTER, FilterBuilder, type FilterDraft } from '../records/list/filter-builder.tsx';
import { linkedFields, useReadsContacts } from '../records/list/linked-fields.ts';
import { draftOf } from '../records/list/smart-lists.tsx';
import type { Condition, Filter, StandardField } from '../records/types.ts';
import { allFields, choiceText, OwnMoney, unitMicros, type FieldRef } from '../records/values.tsx';
import { ReadError, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsList } from '../settings/section.tsx';
import { PersonName } from '../shared/people.tsx';
import { PipelinePicker } from '../shared/pipeline-picker.tsx';
import { usePipelines } from './shared.tsx';

export type SmartTag = ToolOutput<'opportunities.smart-tags.list'>['smartTags'][number];
type Template = ToolOutput<'opportunities.smart-tags.templates.list'>['templates'][number];

export interface SmartTagChip {
  id: string;
  name: string;
  color: string;
}

export const SMART_TAGS_COLUMN = 'smartTags';
export const SMART_TAG_FILTER = 'smartTag';

const READS = ['opportunities.smart-tags.list', 'opportunities.list', 'opportunities.get'] as const;

export function useSmartTags(pipelineId?: string | null) {
  return useToolQuery('opportunities.smart-tags.list', pipelineId === null ? null : pipelineId ? { pipelineId } : {});
}

export function smartTagFields(tags: readonly SmartTag[]): StandardField[] {
  if (tags.length === 0) return [];
  return [
    { key: SMART_TAGS_COLUMN, label: 'opportunities.smartTags.title', type: 'tags', editable: false, defaultColumn: false, sortable: false, filter: false, asked: true },
    {
      key: SMART_TAG_FILTER,
      label: 'opportunities.smartTags.filter',
      type: 'choice',
      options: tags.map((tag) => ({ value: tag.id, label: { text: tag.name } })),
      editable: false,
      defaultColumn: false,
      sortable: false,
      column: false,
    },
  ];
}

export function SmartTagChips({ tags, max = 3 }: { tags: readonly SmartTagChip[]; max?: number }) {
  const { t } = useApp();
  if (tags.length === 0) return null;
  return (
    <ul className="flex min-w-0 flex-wrap items-center gap-1" aria-label={t('opportunities.smartTags.title')} data-testid="smart-tags">
      {tags.slice(0, max).map((tag) => (
        <li key={tag.id} className="flex min-w-0">
          <Tag colour={tag.color} className="max-w-32" data-testid="smart-tag" data-name={tag.name}>
            {tag.name}
          </Tag>
        </li>
      ))}
      {tags.length > max ? <li className="text-caption text-text-muted tabular-nums">{t('opportunities.card.moreTags', { count: String(tags.length - max) })}</li> : null}
    </ul>
  );
}

function filterOf(draft: FilterDraft): Filter | null {
  const [first] = draft.conditions;
  if (first === undefined) return null;
  if (draft.conditions.length === 1) return first;
  return draft.match === 'all' ? { all: draft.conditions } : { any: draft.conditions };
}

interface Editing {
  tag: SmartTag | null;
  name: string;
  description: string;
  color: string;
  pipelineId: string | null;
  rule: FilterDraft | null;
}

export function SmartTagsSettings({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const query = useSmartTags();
  const templates = useToolQuery('opportunities.smart-tags.templates.list', {});
  const pipelines = usePipelines();
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState<Editing | null>(null);
  const kind = useMemo(() => opportunityKind(pipelines.data?.pipelines ?? []), [pipelines.data]);
  const fieldsQuery = useToolQuery('custom-fields.list', { kind: kind.kind });
  const linkLabels = useToolQuery('records.link-labels.list', {});
  const readsContacts = useReadsContacts();
  const fields = useMemo(() => allFields(kind, [...(fieldsQuery.data?.fields ?? []), ...linkedFields(t, kind.kind, linkLabels.data?.labels ?? [], readsContacts)]), [kind, fieldsQuery.data, linkLabels.data, t, readsContacts]);
  const tags = query.data?.smartTags ?? [];
  const pipelineName = (id: string | null) => (id === null ? t('opportunities.smartTags.allPipelines') : (pipelines.data?.pipelines.find((p) => p.id === id)?.name ?? t('opportunities.card.noPipeline')));

  const start = (from: Template | null) =>
    setEditing({ tag: null, name: from?.name ?? '', description: from?.description ?? '', color: from?.color ?? 'blue', pipelineId: null, rule: from ? draftOf(from.filter) : EMPTY_FILTER });
  const edit = (tag: SmartTag) => setEditing({ tag, name: tag.name, description: tag.description, color: tag.color, pipelineId: tag.pipelineId, rule: draftOf(tag.filter) });
  const remove = (tag: SmartTag) =>
    void change({ tool: 'opportunities.smart-tags.delete', input: { id: tag.id }, manage: true, done: () => t('opportunities.smartTags.deleted', { name: tag.name }), refresh: READS });

  return (
    <div className="flex flex-col gap-4" data-testid="smart-tags-settings">
      <SectionHeader
        title={t('opportunities.smartTags.title')}
        actions={
          <Menu>
            <MenuTrigger asChild>
              <Button variant="primary" disabled={readOnly} data-testid="new-smart-tag">
                <Icon icon={Plus} size="sm" />
                {t('opportunities.smartTags.add')}
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem onSelect={() => start(null)} data-testid="smart-tag-blank">
                {t('opportunities.smartTags.blank')}
              </MenuItem>
              {templates.data?.templates.length ? (
                <>
                  <MenuSeparator />
                  <MenuLabel>{t('opportunities.smartTags.readyMade')}</MenuLabel>
                  {templates.data.templates.map((template) => (
                    <MenuItem key={template.key} onSelect={() => start(template)} data-testid="smart-tag-template" data-key={template.key}>
                      <span className="flex min-w-0 flex-col">
                        <span className="truncate">{template.name}</span>
                        <span className="truncate text-small text-text-muted">{template.description}</span>
                      </span>
                    </MenuItem>
                  ))}
                </>
              ) : null}
            </MenuContent>
          </Menu>
        }
      />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList>
        {query.loading ? (
          <div className="p-4">
            <Skeleton className="h-24 w-full rounded-md" />
          </div>
        ) : tags.length > 0 ? (
          <Table aria-label={t('opportunities.smartTags.title')} className="table-fixed">
            <TableHeader>
              <tr>
                <TableHead className="w-56">{t('opportunities.smartTags.name')}</TableHead>
                <TableHead className="w-48">{t('opportunities.smartTags.appliesTo')}</TableHead>
                <TableHead>{t('opportunities.smartTags.rule')}</TableHead>
                <TableHead className="w-40">
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {tags.map((tag) => (
                <TableRow key={tag.id} data-testid="smart-tag-row" data-name={tag.name}>
                  <TableCell>
                    <span className="flex min-w-0 flex-col gap-1">
                      <span className="flex min-w-0">
                        <Tag colour={tag.color}>{tag.name}</Tag>
                      </span>
                      {tag.description ? <span className="truncate text-small text-text-muted">{tag.description}</span> : null}
                    </span>
                  </TableCell>
                  <TableCell>
                    <span className="block truncate text-text-secondary" data-testid="smart-tag-scope">
                      {pipelineName(tag.pipelineId)}
                    </span>
                  </TableCell>
                  <TableCell>
                    <RuleWords rule={draftOf(tag.filter)} fields={fields} />
                  </TableCell>
                  <TableCell className="w-40">
                    <div className="flex items-center justify-end gap-1">
                      <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => edit(tag)} data-testid="edit-smart-tag">
                        {t('settings.pipelines.edit')}
                      </Button>
                      <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => remove(tag)} data-testid="delete-smart-tag">
                        {t('opportunities.smartTags.delete')}
                      </Button>
                    </div>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : null}
      </SettingsList>
      <SmartTagDialog editing={editing} fields={fields} onClose={() => setEditing(null)} />
    </div>
  );
}

function RuleWords({ rule, fields }: { rule: FilterDraft | null; fields: readonly FieldRef[] }) {
  const { t } = useApp();
  if (rule === null) return <span className="text-small text-text-muted">{t('opportunities.smartTags.nested')}</span>;
  return (
    <ul className="flex min-w-0 flex-col gap-0.5 text-small text-text-secondary" data-testid="smart-tag-rule">
      {rule.conditions.length > 1 ? <li className="text-text-muted">{t(rule.match === 'all' ? 'opportunities.smartTags.matchAll' : 'opportunities.smartTags.matchAny')}</li> : null}
      {rule.conditions.map((condition, index) => (
        <li key={index} className="flex min-w-0 flex-wrap items-baseline gap-x-1">
          <ConditionWords condition={condition} field={fields.find((ref) => ref.field.key === condition.field)} />
        </li>
      ))}
    </ul>
  );
}

function ConditionWords({ condition, field: ref }: { condition: Condition; field: FieldRef | undefined }) {
  const { t, format } = useApp();
  const label = ref ? (ref.source === 'standard' ? t(ref.field.label) : ref.field.name) : condition.field;
  if (DAY_COUNTS.has(condition.op)) return <span>{t(`opportunities.smartTags.${condition.op}` as MessageKey, { field: label, count: format.number(Number(condition.value)) })}</span>;
  const person = ref?.source === 'standard' && (ref.field.type === 'owner' || ref.field.type === 'followers' || ref.field.type === 'assignees');
  const one = (value: unknown) => {
    if (person && typeof value === 'string') return <PersonName userId={value} />;
    if (ref?.field.type === 'money' && typeof value === 'number') return <OwnMoney micros={ref.source === 'custom' ? unitMicros(value) : value} />;
    const option = ref?.source === 'standard' && ref.field.type === 'choice' ? ref.field.options?.find((o) => o.value === value) : undefined;
    if (option) return <span>{choiceText(t, option.label)}</span>;
    if (typeof value === 'boolean') return <span>{value ? t('records.value.yes') : t('records.value.no')}</span>;
    return <span>{typeof value === 'string' || typeof value === 'number' ? String(value) : ''}</span>;
  };
  const values = !needsValue(condition.op) ? [] : Array.isArray(condition.value) ? condition.value : [condition.value];
  return (
    <>
      <span className="text-text">{label}</span>
      <span>{t(`records.filter.op.${condition.op}` as MessageKey)}</span>
      {values.map((value, index) => (
        <span key={index} className="flex items-baseline gap-x-1">
          {index > 0 ? <span>{t('opportunities.smartTags.and')}</span> : null}
          {one(value)}
        </span>
      ))}
    </>
  );
}

function SmartTagDialog({ editing, fields, onClose }: { editing: Editing | null; fields: FieldRef[]; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [draft, setDraft] = useState<Editing | null>(editing);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    setDraft(editing);
    setError(null);
  }, [editing]);
  const labelOf = (ref: FieldRef) => (ref.source === 'standard' ? t(ref.field.label) : ref.field.name);
  const set = (patch: Partial<Editing>) => setDraft((d) => (d ? { ...d, ...patch } : d));
  const current = draft?.tag ?? null;
  const rule = draft?.rule ?? null;
  const filter = rule ? filterOf(rule) : null;
  const valid = draft !== null && draft.name.trim() !== '' && (filter !== null || (current !== null && rule === null));

  const save = async () => {
    if (!draft) return;
    setBusy(true);
    setError(null);
    const values = { name: draft.name.trim(), description: draft.description.trim(), color: draft.color as (typeof tagColours)[number], pipelineId: draft.pipelineId };
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    const result = current
      ? await change({
          tool: 'opportunities.smart-tags.update',
          input: { id: current.id, version: current.version, ...values, ...(filter ? { filter } : {}) },
          manage: true,
          done: (saved) => t('opportunities.smartTags.saved', { name: saved.name }),
          refresh: READS,
          onError,
        })
      : filter
        ? await change({
            tool: 'opportunities.smart-tags.create',
            input: { ...values, filter },
            manage: true,
            done: (saved) => t('opportunities.smartTags.added', { name: saved.name }),
            refresh: READS,
            onError,
          })
        : null;
    setBusy(false);
    if (result?.ok) onClose();
  };

  return (
    <Dialog open={editing !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent
        title={current ? t('opportunities.smartTags.editTitle', { name: current.name }) : t('opportunities.smartTags.addTitle')}
        closeLabel={t('shell.close')}
        className="max-w-2xl"
        data-testid="smart-tag-dialog"
      >
        {draft ? (
          <form
            className="flex flex-col gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (valid) void save();
            }}
          >
            {error?.beyond('name', 'description') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.beyond('name', 'description')} data-testid="smart-tag-refused" /> : null}
            <FieldRow label={t('opportunities.smartTags.name')} htmlFor="smart-tag-name" error={error?.fieldMessage('name') ?? null}>
              <Input id="smart-tag-name" autoFocus maxLength={60} value={draft.name} onChange={(e) => set({ name: e.target.value })} />
            </FieldRow>
            <FieldRow label={t('opportunities.smartTags.descriptionLabel')} htmlFor="smart-tag-description" error={error?.fieldMessage('description') ?? null}>
              <Input id="smart-tag-description" maxLength={200} value={draft.description} onChange={(e) => set({ description: e.target.value })} />
            </FieldRow>
            <FieldRow label={t('settings.pipelines.colour')}>
              <Select value={draft.color} onValueChange={(color) => set({ color })}>
                <SelectTrigger aria-label={t('settings.pipelines.colour')} data-testid="smart-tag-colour">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {tagColours.map((c) => (
                    <SelectItem key={c} value={c}>
                      <Tag colour={c}>{t(`settings.colour.${c}` as MessageKey)}</Tag>
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('opportunities.smartTags.appliesTo')} htmlFor="smart-tag-pipeline">
              <div data-testid="smart-tag-pipeline">
                <PipelinePicker
                  id="smart-tag-pipeline"
                  value={draft.pipelineId}
                  onChange={(pipelineId) => set({ pipelineId })}
                  clearable
                  label={t('opportunities.smartTags.appliesTo')}
                  placeholder={t('opportunities.smartTags.allPipelines')}
                />
              </div>
            </FieldRow>
            <FieldRow label={t('opportunities.smartTags.rule')}>
              <div className="flex min-w-0 flex-col gap-2" data-testid="smart-tag-rule-editor">
                {rule ? (
                  <>
                    <RuleWords rule={rule} fields={fields} />
                    <div>
                      <FilterBuilder fields={fields} value={rule} onChange={(next) => set({ rule: next })} labelOf={labelOf} />
                    </div>
                    {rule.conditions.length === 0 ? <p className="text-small text-text-muted">{t('opportunities.smartTags.ruleHint')}</p> : null}
                  </>
                ) : (
                  <p className="text-small text-text-muted">{t('opportunities.smartTags.nested')}</p>
                )}
              </div>
            </FieldRow>
            <div className="flex justify-end gap-2 pt-2">
              <Button type="button" variant="ghost" onClick={onClose}>
                {t('records.cancel')}
              </Button>
              <Button type="submit" variant="primary" disabled={!valid || busy} data-testid="dialog-submit">
                {current ? t('crm.save') : t('opportunities.smartTags.addSubmit')}
              </Button>
            </div>
          </form>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
