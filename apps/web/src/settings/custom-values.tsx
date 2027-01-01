// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Notice, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Braces, Copy, Pencil, Plus, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useToast } from '../shell/toasts.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { SettingsList, SettingsSearch, SettingsSection } from './section.tsx';

interface CustomValue {
  id: string;
  name: string;
  value: string;
  reference: string;
  source: 'sub-account' | 'account';
  locked: boolean;
}

const REFRESH = ['custom-values.list'] as const;

export function CustomValuesSection() {
  const { t } = useApp();
  const toast = useToast();
  const query = useToolQuery('custom-values.list', {});
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState<CustomValue | 'new' | null>(null);
  const [search, setSearch] = useState('');
  const readOnly = refused !== null;
  const words = search.trim().toLowerCase();
  const values = (query.data?.customValues ?? []).filter((v) => !words || v.name.toLowerCase().includes(words) || v.value.toLowerCase().includes(words));

  const copy = ({ name, reference }: CustomValue) =>
    void navigator.clipboard
      .writeText(reference)
      .then(() => toast({ message: t('settings.customValues.copied', { reference: name }) }))
      .catch(() => toast({ message: reference }));

  return (
    <SettingsSection data-testid="settings-custom-values">
      <SectionHeader
        title={t('settings.section.custom-values')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setEditing('new')} data-testid="new-custom-value">
            <Icon icon={Plus} size="sm" />
            {t('settings.customValues.add')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList toolbar={<SettingsSearch label={t('settings.customValues.search')} value={search} onChange={setSearch} />}>
        <Table aria-label={t('settings.section.custom-values')}>
          <TableHeader>
            <tr>
              <TableHead>{t('settings.customValues.name')}</TableHead>
              <TableHead>{t('settings.customValues.reference')}</TableHead>
              <TableHead>{t('settings.customValues.value')}</TableHead>
              <TableHead>
                <span className="sr-only">{t('settings.actions')}</span>
              </TableHead>
            </tr>
          </TableHeader>
          <TableBody>
            {query.loading
              ? Array.from({ length: 3 }, (_, i) => (
                  <TableRow key={i}>
                    {Array.from({ length: 4 }, (__, j) => (
                      <TableCell key={j}>
                        <Skeleton className="w-24" />
                      </TableCell>
                    ))}
                  </TableRow>
                ))
              : values.map((v) => (
                  <TableRow key={v.id} data-testid="custom-value" data-name={v.name}>
                    <TableCell className="text-body-medium">
                      {v.name}
                    </TableCell>
                    <TableCell>
                      <button type="button" className="inline-flex items-center gap-1 text-text-secondary hover:text-text" onClick={() => copy(v)} aria-label={t('settings.customValues.copy', { reference: v.name })}>
                        {t('settings.customValues.copyReference')}
                        <Icon icon={Copy} size="xs" />
                      </button>
                    </TableCell>
                    <TableCell className="max-w-64 truncate text-text-secondary">{v.value}</TableCell>
                    <TableCell>
                      <span className="flex justify-end gap-0.5">
                        <Button variant="ghost" size="icon-sm" aria-label={t('settings.customValues.edit', { name: v.name })} disabled={readOnly || v.locked} onClick={() => setEditing(v)}>
                          <Icon icon={Pencil} size="sm" />
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          aria-label={t('settings.customValues.delete', { name: v.name })}
                          disabled={readOnly || v.locked || v.source === 'account'}
                          onClick={() => void change({ tool: 'custom-values.delete', input: { id: v.id }, manage: true, done: () => t('settings.customValues.deleted', { name: v.name }), refresh: REFRESH })}
                        >
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      </span>
                    </TableCell>
                  </TableRow>
                ))}
          </TableBody>
        </Table>
        {!query.loading && !query.error && values.length === 0 ? <EmptyState icon={Braces} title={words ? t('settings.customValues.noMatches') : t('settings.customValues.none')} /> : null}
      </SettingsList>
      <ValueDialog value={editing} onClose={() => setEditing(null)} />
    </SettingsSection>
  );
}

function ValueDialog({ value, onClose }: { value: CustomValue | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const current = value === 'new' ? null : value;
  const [name, setName] = useState('');
  const [text, setText] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);

  useEffect(() => {
    if (value === null) return;
    setName(current?.name ?? '');
    setText(current?.value ?? '');
    setError(null);
  }, [value]);

  const save = async () => {
    const input = current ? { id: current.id, ...(name.trim() !== current.name ? { name: name.trim() } : {}), ...(text !== current.value ? { value: text } : {}) } : { name: name.trim(), value: text };
    const result = await change({
      tool: current ? 'custom-values.update' : 'custom-values.create',
      input,
      manage: true,
      done: (saved) => (current ? t('settings.customValues.saved', { name: saved.name }) : t('settings.customValues.added', { name: saved.name })),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (result.ok) onClose();
  };

  return (
    <Dialog open={value !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={current ? t('settings.customValues.editTitle', { name: current.name }) : t('settings.customValues.addTitle')} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          {error && !error.fieldMessage('name') && !error.fieldMessage('value') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
          <FieldRow label={t('settings.customValues.name')} htmlFor="custom-value-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="custom-value-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('settings.customValues.value')} htmlFor="custom-value-value" error={error?.fieldMessage('value') ?? null}>
            <Textarea id="custom-value-value" value={text} onChange={(e) => setText(e.target.value)} />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!name.trim()} data-testid="dialog-submit">
              {current ? t('crm.save') : t('settings.customValues.addSubmit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
