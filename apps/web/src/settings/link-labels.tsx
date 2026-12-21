// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch } from '@mados/ui';
import { Link2, Pencil, Plus, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { LinkLabel } from '../records/page/links.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { SettingsList, SettingsSection } from './section.tsx';

const REFRESH = ['records.link-labels.list', 'records.links.list'] as const;
const BUILT_IN = ['contact', 'company', 'opportunity'] as const;

function useLinkKinds(): { kinds: { kind: string; name: string }[]; nameOf: (kind: string) => string } {
  const { t } = useApp();
  const objects = useToolQuery('custom-objects.list', {});
  const kinds = [
    ...BUILT_IN.map((kind) => ({ kind, name: t(`records.${kind}.one` as MessageKey) })),
    ...(objects.data?.objects ?? []).filter((o) => o.deletedAt === null).map((o) => ({ kind: o.kind, name: o.singular })),
  ];
  return { kinds, nameOf: (kind) => kinds.find((k) => k.kind === kind)?.name ?? kind };
}

function LabelDialog({ label, onClose }: { label: LinkLabel | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { kinds, nameOf } = useLinkKinds();
  const current = label === 'new' ? null : label;
  const [name, setName] = useState('');
  const [otherName, setOtherName] = useState('');
  const [fromKind, setFromKind] = useState('contact');
  const [toKind, setToKind] = useState('company');
  const [fromMany, setFromMany] = useState(true);
  const [toMany, setToMany] = useState(true);
  const [automatic, setAutomatic] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (label === null) return;
    setName(current?.name ?? '');
    setOtherName(current?.otherName ?? '');
    setFromKind(current?.fromKind ?? 'contact');
    setToKind(current?.toKind ?? 'company');
    setFromMany(current?.fromMany ?? true);
    setToMany(current?.toMany ?? true);
    setAutomatic(current?.automatic ?? false);
    setError(null);
  }, [label, current]);

  const save = async () => {
    const other = otherName.trim();
    const update: ToolInput<'records.link-labels.update'> | null = current
      ? {
          id: current.id,
          ...(name.trim() !== current.name ? { name: name.trim() } : {}),
          ...(other && other !== current.otherName ? { otherName: other } : {}),
          ...(fromMany !== current.fromMany ? { fromMany } : {}),
          ...(toMany !== current.toMany ? { toMany } : {}),
          ...(automatic !== current.automatic ? { automatic } : {}),
        }
      : null;
    if (update && Object.keys(update).length === 1) return onClose();
    setBusy(true);
    setError(null);
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    const result = update
      ? await change({ tool: 'records.link-labels.update', input: update, manage: true, done: (saved) => t('settings.linkLabels.changed', { name: saved.name }), refresh: REFRESH, onError })
      : await change({
          tool: 'records.link-labels.create',
          input: { name: name.trim(), ...(other ? { otherName: other } : {}), fromKind, toKind, fromMany, toMany },
          manage: true,
          done: (saved) => t('settings.linkLabels.added', { name: saved.name }),
          refresh: REFRESH,
          onError,
        });
    setBusy(false);
    if (result.ok) onClose();
  };

  const kindSelect = (id: string, value: string, set: (kind: string) => void, label: string) => (
    <FieldRow label={label} htmlFor={id}>
      <Select value={value} onValueChange={set} disabled={current !== null}>
        <SelectTrigger id={id} data-testid={id}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {kinds.map((k) => (
            <SelectItem key={k.kind} value={k.kind}>
              {k.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </FieldRow>
  );

  return (
    <Dialog open={label !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent
        title={current ? t('settings.linkLabels.edit', { name: current.name }) : t('settings.linkLabels.new')}
        closeLabel={t('shell.close')}
        data-testid="link-label-dialog"
      >
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          {error && !error.fieldMessage('name') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
          {kindSelect('label-from-kind', fromKind, setFromKind, t('settings.linkLabels.fromKind'))}
          <FieldRow label={t('settings.linkLabels.name', { kind: nameOf(fromKind) })} htmlFor="label-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="label-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} placeholder={t('settings.linkLabels.namePlaceholder')} data-testid="label-name" />
          </FieldRow>
          {kindSelect('label-to-kind', toKind, setToKind, t('settings.linkLabels.toKind'))}
          <FieldRow label={t('settings.linkLabels.otherName', { kind: nameOf(toKind) })} htmlFor="label-other-name">
            <Input id="label-other-name" value={otherName} onChange={(e) => setOtherName(e.target.value)} placeholder={t('settings.linkLabels.otherNamePlaceholder')} data-testid="label-other-name" />
          </FieldRow>
          <div className="flex min-h-control items-center justify-between gap-3 py-1">
            <Label htmlFor="label-from-many">{t('settings.linkLabels.many', { kind: nameOf(fromKind) })}</Label>
            <Switch id="label-from-many" checked={fromMany} onCheckedChange={setFromMany} />
          </div>
          <div className="flex min-h-control items-center justify-between gap-3 py-1">
            <Label htmlFor="label-to-many">{t('settings.linkLabels.many', { kind: nameOf(toKind) })}</Label>
            <Switch id="label-to-many" checked={toMany} onCheckedChange={setToMany} />
          </div>
          {current ? (
            <div className="flex min-h-control items-center justify-between gap-3 py-1">
              <Label htmlFor="label-automatic">{t('settings.linkLabels.automatic')}</Label>
              <Switch id="label-automatic" checked={automatic} onCheckedChange={setAutomatic} />
            </div>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !name.trim()} data-testid="label-save">
              {current ? t('settings.linkLabels.save') : t('settings.linkLabels.add')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function LinkLabelsSection() {
  const { t } = useApp();
  const query = useToolQuery('records.link-labels.list', {});
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const { nameOf } = useLinkKinds();
  const [editing, setEditing] = useState<LinkLabel | 'new' | null>(null);
  const readOnly = refused !== null;
  const labels = query.data?.labels ?? [];

  const remove = (label: LinkLabel) =>
    void change({ tool: 'records.link-labels.delete', input: { id: label.id }, manage: true, done: () => t('settings.linkLabels.deleted', { name: label.name }), refresh: REFRESH });

  return (
    <SettingsSection data-testid="settings-link-labels">
      <SectionHeader
        title={t('settings.section.link-labels')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setEditing('new')} data-testid="new-link-label">
            <Icon icon={Plus} size="sm" />
            {t('settings.linkLabels.new')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList>
        {query.loading ? (
          <div className="p-4">
            <Skeleton className="h-24 w-full rounded-md" />
          </div>
        ) : labels.length === 0 ? (
          <EmptyState icon={Link2} title={t('settings.linkLabels.none')} />
        ) : (
          <ul aria-label={t('settings.section.link-labels')} className="flex flex-col">
            {labels.map((label) => (
              <li key={label.id} className="flex items-center gap-3 border-b border-border px-4 py-3 last:border-b-0" data-testid="link-label-row" data-name={label.name}>
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="flex min-w-0 flex-wrap items-center gap-2 text-body-medium text-text">
                    {t('settings.linkLabels.pair', { name: label.name, otherName: label.otherName })}
                    {label.automatic ? <Badge tone="accent">{t('settings.linkLabels.automaticBadge')}</Badge> : null}
                  </span>
                  <span className="truncate text-small text-text-secondary">
                    {t('settings.linkLabels.joins', {
                      from: nameOf(label.fromKind),
                      to: nameOf(label.toKind),
                      fromCount: label.fromMany ? t('settings.linkLabels.manyShort') : t('settings.linkLabels.oneShort'),
                      toCount: label.toMany ? t('settings.linkLabels.manyShort') : t('settings.linkLabels.oneShort'),
                    })}
                  </span>
                </div>
                <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.linkLabels.edit', { name: label.name })} onClick={() => setEditing(label)}>
                  <Icon icon={Pencil} size="sm" />
                </Button>
                <Button variant="ghost" size="icon-sm" disabled={readOnly} aria-label={t('settings.linkLabels.delete', { name: label.name })} onClick={() => remove(label)} data-testid="link-label-delete">
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </li>
            ))}
          </ul>
        )}
      </SettingsList>
      <LabelDialog label={editing} onClose={() => setEditing(null)} />
    </SettingsSection>
  );
}
