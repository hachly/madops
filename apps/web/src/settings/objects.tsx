// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { Link, useParams } from '@tanstack/react-router';
import { Boxes, MoreHorizontal, Plus, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { CustomObject } from '../records/kinds.ts';
import { TemplateField } from '../shared/templates/template-picker.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { CHOICE, optionsOf, OptionsRow } from './field-dialogs.tsx';
import { SettingsCard, SettingsSection } from './section.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';

const FIELD_TYPES = ['text', 'long-text', 'number', 'money', 'date', 'checkbox', 'single-choice', 'multiple-choice', 'phone', 'email', 'link', 'file'] as const;
const OPTIONS_PATH = 'addFields.0.options';
const REFRESH = ['custom-objects.list', 'custom-objects.get', 'custom-fields.list', 'custom-objects.records.list'] as const;

export function ObjectsSection() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const query = useToolQuery('custom-objects.list', {});
  const { refused } = useSettingsAccess();
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<CustomObject | null>(null);
  const [deleting, setDeleting] = useState<CustomObject | null>(null);
  const readOnly = refused !== null;
  const objects = query.data?.objects ?? [];

  return (
    <SettingsSection data-testid="settings-objects">
      <SectionHeader
        title={t('settings.section.objects')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setAdding(true)} data-testid="new-object">
            <Icon icon={Plus} size="sm" />
            {t('settings.objects.add')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {query.loading ? <Skeleton className="h-24 w-full rounded-md" /> : null}
      {!query.loading && !query.error && objects.length === 0 ? (
        <SettingsCard>
          <EmptyState icon={Boxes} title={t('crm.objects.none')} />
        </SettingsCard>
      ) : null}
      {objects.length > 0 ? (
        <div className="grid items-start gap-6 lg:grid-cols-2">
          {objects.map((object) => (
            <SettingsCard
              key={object.id}
              title={
                <span className="flex min-w-0 items-center gap-3">
                  <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-accent-soft text-text-accent">
                    <Icon icon={Boxes} size="sm" />
                  </span>
                  <span className="truncate">{object.plural}</span>
                </span>
              }
              data-testid="object-card"
              data-name={object.plural}
              aside={
                <span className="flex items-center gap-1">
                  {subAccountId ? (
                    <Button size="sm" variant="ghost" asChild>
                      <Link to="/s/$subAccountId/objects" params={{ subAccountId }} search={{ object: object.key }}>
                        {t('settings.objects.open', { plural: object.plural })}
                      </Link>
                    </Button>
                  ) : null}
                  <Menu>
                    <MenuTrigger asChild>
                      <Button variant="ghost" size="icon-sm" aria-label={t('settings.actions')} disabled={readOnly}>
                        <Icon icon={MoreHorizontal} size="sm" />
                      </Button>
                    </MenuTrigger>
                    <MenuContent>
                      <MenuItem onSelect={() => setEditing(object)}>{t('settings.objects.edit')}</MenuItem>
                      <MenuItem className="text-danger" onSelect={() => setDeleting(object)}>
                        <Icon icon={Trash2} size="sm" />
                        {t('settings.objects.delete')}
                      </MenuItem>
                    </MenuContent>
                  </Menu>
                </span>
              }
            >
              <div className="flex flex-col gap-3 p-6">
                <Mono className="text-small text-text-muted">{object.key}</Mono>
                <ul className="flex flex-wrap gap-1">
                  {object.fields.map((f) => (
                    <li key={f.id}>
                      <Badge tone={f.key === object.nameFieldKey ? 'accent' : 'neutral'}>{f.name}</Badge>
                    </li>
                  ))}
                </ul>
              </div>
            </SettingsCard>
          ))}
        </div>
      ) : null}
      <AddObjectDialog open={adding} onClose={() => setAdding(false)} />
      <EditObjectDialog object={editing} onClose={() => setEditing(null)} />
      <DeleteObjectDialog object={deleting} onClose={() => setDeleting(null)} />
    </SettingsSection>
  );
}

export function AddObjectDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const templates = useToolQuery('custom-objects.templates.list', open ? {} : null);
  const [from, setFrom] = useState<TemplateCard | null>(null);
  const [singular, setSingular] = useState('');
  const [plural, setPlural] = useState('');
  const [nameField, setNameField] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);

  useEffect(() => {
    if (!open) return;
    setFrom(null);
    setSingular('');
    setPlural('');
    setNameField(t('settings.objects.defaultNameField'));
    setError(null);
  }, [open]);

  const template = templates.data?.templates.find((x) => x.id === from?.id) ?? null;
  const pick = (card: TemplateCard | null) => {
    setFrom(card);
    const chosen = templates.data?.templates.find((x) => x.id === card?.id);
    if (chosen) {
      setSingular(chosen.singular);
      setPlural(chosen.plural);
    }
  };

  const save = async () => {
    const input = template
      ? { templateId: template.id, singular: singular.trim(), plural: plural.trim(), preview: false }
      : { singular: singular.trim(), plural: plural.trim(), nameField: { name: nameField.trim(), unique: false }, fields: [], preview: false };
    const result = await change({
      tool: 'custom-objects.create',
      input,
      manage: true,
      done: () => t('settings.objects.added', { plural: plural.trim() }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (result.ok) onClose();
  };

  const valid = singular.trim() !== '' && plural.trim() !== '' && (template !== null || nameField.trim() !== '');
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('settings.objects.addTitle')} closeLabel={t('shell.close')} data-testid="object-dialog">
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (valid) void save();
          }}
        >
          {error?.beyond('singular', 'plural', 'nameField.name') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.beyond('singular', 'plural', 'nameField.name')} /> : null}
          <FieldRow label={t('settings.objects.from')} htmlFor="object-from">
            <TemplateField
              id="object-from"
              type="custom-object"
              value={from}
              onChange={pick}
              clearable
              placeholder={t('settings.objects.scratch')}
              testId="object-template"
            />
          </FieldRow>
          {template ? <p className="pb-1 text-small text-text-muted">{t('settings.objects.templateFields', { fields: template.fields.map((f) => f.name).join(', ') })}</p> : null}
          <FieldRow label={t('settings.objects.singular')} htmlFor="object-singular" error={error?.fieldMessage('singular') ?? null}>
            <Input id="object-singular" autoFocus value={singular} onChange={(e) => setSingular(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('settings.objects.plural')} htmlFor="object-plural" error={error?.fieldMessage('plural') ?? null}>
            <Input id="object-plural" value={plural} onChange={(e) => setPlural(e.target.value)} />
          </FieldRow>
          {template ? null : (
            <FieldRow label={t('settings.objects.nameField')} htmlFor="object-name-field" error={error?.fieldMessage('nameField.name') ?? null}>
              <Input id="object-name-field" value={nameField} onChange={(e) => setNameField(e.target.value)} />
            </FieldRow>
          )}
          <CreateFooter onCancel={onClose} action={t('settings.objects.addSubmit')} disabled={!valid} testId="dialog-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

function EditObjectDialog({ object, onClose }: { object: CustomObject | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [singular, setSingular] = useState('');
  const [plural, setPlural] = useState('');
  const [fieldName, setFieldName] = useState('');
  const [fieldType, setFieldType] = useState<(typeof FIELD_TYPES)[number]>('text');
  const [options, setOptions] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);

  useEffect(() => {
    if (!object) return;
    setSingular(object.singular);
    setPlural(object.plural);
    setFieldName('');
    setFieldType('text');
    setOptions('');
    setError(null);
  }, [object]);

  const save = async () => {
    if (!object) return;
    const input = {
      id: object.id,
      ...(singular.trim() !== object.singular ? { singular: singular.trim() } : {}),
      ...(plural.trim() !== object.plural ? { plural: plural.trim() } : {}),
      ...(fieldName.trim() ? { addFields: [{ name: fieldName.trim(), type: fieldType, unique: false, required: false, ...(CHOICE.includes(fieldType) ? { options: optionsOf(options) } : {}) }] } : {}),
    };
    if (Object.keys(input).length === 1) return onClose();
    const result = await change({
      tool: 'custom-objects.update',
      input,
      manage: true,
      done: (saved) => t('settings.objects.saved', { plural: saved.plural }),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (result.ok) onClose();
  };

  return (
    <Dialog open={object !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('settings.objects.editTitle', { plural: object?.plural ?? '' })} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (singular.trim() && plural.trim()) void save();
          }}
        >
          {error?.beyond(OPTIONS_PATH) ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.beyond(OPTIONS_PATH)} /> : null}
          <FieldRow label={t('settings.objects.singular')} htmlFor="edit-singular">
            <Input id="edit-singular" value={singular} onChange={(e) => setSingular(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('settings.objects.plural')} htmlFor="edit-plural">
            <Input id="edit-plural" value={plural} onChange={(e) => setPlural(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('settings.objects.newField')} htmlFor="edit-field-name">
            <div className="flex gap-2">
              <Input id="edit-field-name" placeholder={t('settings.objects.newFieldHint')} value={fieldName} onChange={(e) => setFieldName(e.target.value)} />
              <Select value={fieldType} onValueChange={(value) => setFieldType(FIELD_TYPES.find((type) => type === value) ?? 'text')}>
                <SelectTrigger className="w-40 shrink-0" aria-label={t('settings.objects.fieldType')}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {FIELD_TYPES.map((type) => (
                    <SelectItem key={type} value={type}>
                      {t(`settings.fieldType.${type}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </FieldRow>
          {CHOICE.includes(fieldType) ? <OptionsRow value={options} onChange={setOptions} error={error?.fieldMessage(OPTIONS_PATH) ?? null} /> : null}
          <CreateFooter onCancel={onClose} action={t('crm.save')} testId="dialog-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

function DeleteObjectDialog({ object, onClose }: { object: CustomObject | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [preview, setPreview] = useState<{ records: number; usedBy: { name: string }[] } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    setPreview(null);
    setProblem(null);
    if (!object) return;
    api
      .call('custom-objects.delete', { id: object.id, preview: true })
      .then(setPreview)
      .catch((error: Error) => setProblem(error.message));
  }, [object?.id]);

  const remove = async () => {
    if (!object) return;
    const result = await change({ tool: 'custom-objects.delete', input: { id: object.id, preview: false }, manage: true, done: () => t('settings.objects.deleted', { plural: object.plural }), refresh: REFRESH });
    if (result.ok) onClose();
  };

  return (
    <Dialog open={object !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('settings.objects.deleteTitle', { plural: object?.plural ?? '' })} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          {problem ? <Notice tone="danger" title={t('settings.refusedTitle')} description={problem} /> : null}
          {preview ? (
            <p className="text-body text-text">
              {t('settings.objects.deletePreview', { count: format.number(preview.records), plural: object?.plural ?? '' })}
              {preview.usedBy.length ? ` ${t('settings.pipelines.usedBy', { names: preview.usedBy.map((u) => u.name).join(', ') })}` : ''}
            </p>
          ) : (
            <Skeleton className="w-3/4" />
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={!preview} onClick={() => void remove()}>
              {t('settings.objects.delete')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
