// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Combobox, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { X } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { columnOf, firstMatches, matchedColumns, toSave, type Match, type NotionColumn } from '../notion-columns.ts';
import { Field, Named, obj, Section, str, TextField, type FormProps } from './fields.tsx';

function ToSettings({ children }: { children: ReactNode }) {
  const { subAccountId } = useParams({ strict: false });
  if (!subAccountId) return null;
  return (
    <Button asChild size="sm">
      <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'notion' }} data-testid="notion-step-settings">
        {children}
      </Link>
    </Button>
  );
}

export function NotionPageForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const list = useToolQuery('notion.connections.list', {});
  const connections = (list.data?.connections ?? []).filter((c) => c.status !== 'disconnected');
  const saved = str(input['connectionId']);
  const only = connections.length === 1 ? connections[0] : undefined;
  const connection = connections.find((c) => c.id === (saved || only?.id));
  const live = connection?.status === 'connected' ? connection.id : null;
  const databases = useToolQuery('notion.databases.list', live === null ? null : { connectionId: live });
  const database = str(input['database']);
  const allowed = databases.data?.databases;
  const listed = allowed?.find((d) => d.id === database);
  const read = useToolQuery('notion.databases.get', live !== null && allowed && database ? { connectionId: live, database } : null);
  const matches = matchedColumns(input['columns']);
  const found = !listed || read.data?.id === database ? read.data : undefined;
  const columns = found?.columns;
  const save = (next: readonly Match[], soon = false) => set({ input: { ...input, columns: toSave(next) } }, soon);

  const toFill = useRef<string | null>(null);
  useEffect(() => {
    if (!columns || toFill.current !== database) return;
    toFill.current = null;
    save(firstMatches(columns, matches));
  });

  if (!list.data) return list.error ? <Notice tone="danger" title={list.error.message} /> : <Skeleton className="h-16 w-full" />;
  if (connections.length === 0) return <Notice tone="info" title={t('automation.panel.notion.none')} action={<ToSettings>{t('automation.panel.notion.connect')}</ToSettings>} data-testid="notion-step-none" />;
  return (
    <>
      {connections.length > 1 || (saved && !connection) ? (
        <Named
          label={t('automation.panel.notion.workspace')}
          value={saved}
          items={connections.map((c) => ({ id: c.id, name: c.workspaceName ?? c.workspace }))}
          readOnly={readOnly}
          onChange={(connectionId) => set({ input: { ...input, connectionId: connectionId ?? '', database: '' } }, false)}
        />
      ) : null}
      {connection?.status === 'revoked' ? <Notice tone="warning" title={t('notion.revoked')} action={<ToSettings>{t('connections.reconnect')}</ToSettings>} /> : null}
      {databases.error ? (
        <Notice tone="danger" title={databases.error.message} action={<Button size="sm" onClick={() => void databases.refresh()}>{t('automation.panel.notion.retry')}</Button>} />
      ) : live !== null && !allowed ? (
        <Skeleton className="h-16 w-full" />
      ) : null}
      {allowed?.length === 0 ? <Notice tone="info" title={t('automation.panel.notion.noDatabases')} action={<ToSettings>{t('automation.panel.notion.chooseDatabases')}</ToSettings>} /> : null}
      {allowed && live !== null && (allowed.length > 0 || database) ? (
        <Field label={t('automation.panel.notion.database')}>
          {(id) => (
            <Combobox
              id={id}
              options={allowed.map((d) => ({ id: d.id, label: d.name }))}
              value={(listed ?? found)?.id ?? (database || null)}
              valueLabel={(listed ?? found)?.name ?? (read.error ? t('automation.trigger.gone') : '')}
              disabled={readOnly}
              onValueChange={(next) => {
                if (!next || next === database) return;
                toFill.current = next;
                set({ input: { ...input, connectionId: live, database: next } }, false);
              }}
              text={{ label: t('automation.panel.notion.database'), placeholder: t('automation.panel.notion.chooseDatabase'), search: t('automation.panel.notion.searchDatabases'), empty: t('automation.panel.notion.noMatch') }}
            />
          )}
        </Field>
      ) : null}
      {read.error ? <Notice tone="danger" title={read.error.message} action={<Button size="sm" onClick={() => void read.refresh()}>{t('automation.panel.notion.retry')}</Button>} /> : null}
      {allowed && database && !columns && !read.error ? <Skeleton className="h-32 w-full" /> : null}
      {columns ? <Columns columns={columns} matches={matches} save={save} readOnly={readOnly} /> : null}
    </>
  );
}

function Columns({ columns, matches, save, readOnly }: { columns: readonly NotionColumn[]; matches: readonly Match[]; save: (next: readonly Match[], soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const matched = new Set(matches.map((m) => columnOf(columns, m)?.id));
  const left = columns.filter((c) => !matched.has(c.id));
  const put = (at: number, next: Match | null, soon?: boolean) => save(matches.flatMap((m, i) => (i === at ? (next ? [next] : []) : [m])), soon);
  return (
    <Section title={t('automation.panel.notion.columns')} testId="notion-step-columns">
      {matches.map((match, at) => (
        <Row key={match.id ?? match.name} match={match} column={columnOf(columns, match)} readOnly={readOnly} onChange={(next, soon) => put(at, next, soon)} onRemove={() => put(at, null)} />
      ))}
      {left.length > 0 && !readOnly ? (
        <Combobox
          options={left.map((c) => ({ id: c.id, label: c.name, hint: t(`automation.panel.notion.type.${c.type}` as MessageKey) }))}
          value={null}
          onValueChange={(id) => {
            const column = left.find((c) => c.id === id);
            if (column) save([...matches, { id: column.id, name: column.name, value: '' }]);
          }}
          text={{ label: t('automation.panel.notion.addColumn'), placeholder: t('automation.panel.notion.addColumn'), search: t('automation.panel.notion.searchColumns'), empty: t('automation.panel.notion.noMatch') }}
        />
      ) : null}
    </Section>
  );
}

function Row({ match, column, readOnly, onChange, onRemove }: { match: Match; column: NotionColumn | undefined; readOnly: boolean; onChange: (next: Match, soon?: boolean) => void; onRemove: () => void }) {
  const { t } = useApp();
  const remove = readOnly ? null : (
    <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.notion.remove', { column: match.name })} onClick={onRemove} data-testid="notion-column-remove">
      <Icon icon={X} size="sm" />
    </Button>
  );
  if (!column || column.name !== match.name) {
    const fix = readOnly ? undefined : column ? (
      <Button size="sm" onClick={() => onChange({ ...match, id: column.id, name: column.name })} data-testid="notion-column-rename">
        {t('automation.panel.notion.useNewName')}
      </Button>
    ) : (
      <Button size="sm" onClick={onRemove}>{t('automation.panel.notion.removeColumn')}</Button>
    );
    const title = column ? t('automation.panel.notion.renamed', { column: match.name, now: column.name }) : t('automation.panel.notion.gone', { column: match.name });
    return <Notice tone="warning" title={title} action={fix} data-testid="notion-column-changed" />;
  }
  return (
    <div className="flex items-start gap-1" data-testid="notion-column">
      <div className="min-w-0 flex-1">
        <Value column={column} value={match.value} readOnly={readOnly} onChange={(value, soon) => onChange({ ...(match.id === undefined ? {} : { id: match.id }), name: match.name, value }, soon)} />
      </div>
      {remove}
    </div>
  );
}

const HINTS: Partial<Record<NotionColumn['type'], MessageKey>> = { number: 'automation.panel.notion.numberHint', date: 'automation.panel.notion.dateHint', choices: 'automation.panel.notion.choicesHint' };
const OTHER = '\u0000other';
const YES_NO = ['yes', 'no'];

function Value({ column, value, readOnly, onChange }: { column: NotionColumn; value: string; readOnly: boolean; onChange: (value: string, soon?: boolean) => void }) {
  const { t } = useApp();
  const fixed = column.type === 'checkbox' ? YES_NO : column.type === 'choice' ? column.choices : [];
  const [typing, setTyping] = useState(value !== '' && !fixed.includes(value));
  const hint = HINTS[column.type];
  const own = <TextField label={column.name} value={value} readOnly={readOnly} {...(hint && fixed.length === 0 ? { hint: t(hint) } : {})} onChange={onChange} />;
  if (fixed.length === 0) return own;
  const words = (one: string) => (column.type === 'checkbox' ? t(`automation.panel.notion.${one}` as MessageKey) : one);
  const select = (
    <Select
      value={typing ? OTHER : value}
      disabled={readOnly}
      onValueChange={(next) => {
        setTyping(next === OTHER);
        onChange(next === OTHER ? '' : next);
      }}
    >
      <SelectTrigger aria-label={column.name}>
        <SelectValue placeholder={t('automation.panel.choose')} />
      </SelectTrigger>
      <SelectContent>
        {fixed.map((one) => (
          <SelectItem key={one} value={one}>
            {words(one)}
          </SelectItem>
        ))}
        <SelectItem value={OTHER}>{t('automation.panel.notion.fromField')}</SelectItem>
      </SelectContent>
    </Select>
  );
  return typing ? (
    <div className="flex flex-col gap-2">
      {own}
      {select}
    </div>
  ) : (
    <Field label={column.name}>{() => select}</Field>
  );
}
