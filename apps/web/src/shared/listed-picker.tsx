// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, Tag, type ComboboxOption, type ComboboxProps } from '@mados/ui';
import { useMemo, useState } from 'react';
import { useNamedToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useSearchQuery } from './list-search.ts';
import { useWholeList, type PagedTool, type RowOf, type RowsKey } from './pages.tsx';

type Searched = { [N in PagedTool]: ToolInput<N> extends { query?: string | undefined } ? N : never }[PagedTool];

export interface Listed<R> {
  list: Searched;
  rows: string;
  input: object;
  id(row: R): string | null;
  name(row: R): string;
}

export function listed<N extends Searched, K extends RowsKey<N>>(list: N, rows: K, input: Omit<ToolInput<N>, 'cursor' | 'limit' | 'query'> = {} as ToolInput<N>, id: (row: RowOf<N, K>) => string | null = (row) => (row as { id: string }).id): Listed<RowOf<N, K>> {
  return { list, rows, input, id, name: (row) => (row as { name: string | null }).name ?? '' };
}

export const AGENTS = listed('live-ai-agents.list', 'agents');
export const WORKFLOWS = listed('workflows.list', 'workflows');
export const PUBLISHED_WORKFLOWS = listed('workflows.list', 'workflows', { status: ['published'] });
export const KNOWLEDGE = listed('knowledge-bases.list', 'knowledgeBases');
export const PRODUCTS = listed('payments.products.list', 'products');
export const EMAIL_TEMPLATES = listed('email-templates.list', 'templates');
export const TRIGGER_LINKS = listed('links.list', 'links', { kind: 'trigger' });
export const FORMS = listed('sites.projects.list', 'projects', { type: 'form' }, (row) => row.formId);
export const SURVEYS = listed('sites.projects.list', 'projects', { type: 'survey' }, (row) => row.formId);
export const QUIZZES = listed('sites.projects.list', 'projects', { type: 'quiz' }, (row) => row.formId);

export function usePickerSearch() {
  const [opened, setOpened] = useState(false);
  const [typed, setTyped] = useState('');
  const { query, update } = useSearchQuery();
  return {
    opened,
    query: query.trim(),
    typing: typed !== query,
    bind: {
      onOpen: () => setOpened(true),
      onClose: () => setOpened(false),
      onQueryChange: (text: string) => {
        setTyped(text);
        update(text);
      },
    },
  };
}

export function MoreToFind() {
  const { t } = useApp();
  return <p className="border-t border-border px-3 py-2 text-small text-text-muted">{t('shared.pages.search')}</p>;
}

export function useListed<R>(of: Listed<R>, ids: readonly string[]) {
  const list = useWholeList(of.list as 'workflows.list', of.rows as 'workflows', ids.length === 0 ? null : of.input, { ids, idsOf: (row) => [of.id(row as R) ?? ''] });
  const byId = useMemo(() => new Map((list.rows as readonly R[]).map((row) => [of.id(row), row])), [list.rows, of]);
  return {
    row: (id: string) => byId.get(id),
    name: (id: string) => {
      const row = byId.get(id);
      return row === undefined ? undefined : of.name(row);
    },
    gone: (id: string) => list.complete && !byId.has(id),
    loading: list.loading,
  };
}

const NONE = '';

export interface ListedPickerProps<R> {
  of: Listed<R>;
  value: string | null;
  onChange: (id: string | null, row: R | null, way?: string) => void;
  label: string;
  none?: string;
  gone?: string;
  placeholder?: string;
  empty?: string;
  only?: (row: R) => boolean;
  hint?: (row: R) => string | undefined;
  ways?: (row: R) => readonly { value: string; label: string }[];
  exclude?: readonly string[];
  disabled?: boolean;
  id?: string;
  testId?: string;
  className?: string;
  trigger?: ComboboxProps['trigger'];
}

export function ListedPicker<R>({ of, value, onChange, label, none, gone, placeholder, empty, only, hint, ways, exclude, trigger, ...rest }: ListedPickerProps<R>) {
  const { t } = useApp();
  const search = usePickerSearch();
  const found = useNamedToolQuery<Record<string, unknown>>(of.list, search.opened ? { limit: 200, ...of.input, ...(search.query ? { query: search.query } : {}) } : null);
  const chosen = useListed(of, value === null ? [] : [value]);
  const rows = ((found.data?.[of.rows] as readonly R[] | undefined) ?? []).filter((row) => {
    const id = of.id(row);
    return id !== null && !exclude?.includes(id) && (only === undefined || only(row) || id === value);
  });
  const options = rows.flatMap((row): ComboboxOption[] => {
    const id = of.id(row) ?? '';
    if (ways) return ways(row).map((way) => ({ id: `${id}/${way.value}`, label: way.label }));
    const extra = hint?.(row);
    return [{ id, label: of.name(row) || t('shared.record.unnamed'), ...(extra ? { hint: extra } : {}) }];
  });
  const pick = (option: string) => {
    const [id = option, way] = ways ? option.split('/') : [option];
    onChange(id, rows.find((row) => of.id(row) === id) ?? null, way);
  };
  if (none !== undefined && search.query === '') options.unshift({ id: NONE, label: none });
  const valueLabel = value === null ? none : (chosen.name(value) ?? (chosen.gone(value) ? (gone ?? t('shared.record.gone')) : undefined));
  return (
    <Combobox
      {...rest}
      {...search.bind}
      options={options}
      value={value ?? (none === undefined ? null : NONE)}
      onValueChange={(id) => (id === null || id === NONE ? onChange(null, null) : pick(id))}
      loading={found.loading || search.typing}
      footer={found.data?.['cursor'] ? <MoreToFind /> : undefined}
      {...(valueLabel !== undefined ? { valueLabel } : {})}
      {...(trigger ? { trigger } : {})}
      text={{
        label,
        placeholder: placeholder ?? t(value === null ? 'shared.record.choose' : 'shared.loading'),
        search: t('shared.record.find'),
        empty: found.error?.message ?? (search.query === '' && empty ? empty : t('shared.record.empty')),
        loading: t('shared.loading'),
      }}
    />
  );
}

export function ListedPickers<R>({ of, value, onChange, disabled, exclude = [], gone, ...rest }: Omit<ListedPickerProps<R>, 'value' | 'onChange' | 'none' | 'trigger'> & { value: readonly string[]; onChange: (ids: string[]) => void }) {
  const { t } = useApp();
  const chosen = useListed(of, value);
  return (
    <div className="flex flex-col gap-1">
      {value.length > 0 ? (
        <ul className="flex flex-wrap gap-1" aria-label={rest.label} data-testid={rest.testId ? `${rest.testId}-chosen` : undefined}>
          {value.map((id) => {
            const name = chosen.name(id) ?? (chosen.gone(id) ? (gone ?? t('shared.record.gone')) : t('shared.loading'));
            return (
              <li key={id}>
                <Tag {...(disabled ? {} : { removeLabel: t('shared.person.remove', { name }), onRemove: () => onChange(value.filter((v) => v !== id)) })}>{name}</Tag>
              </li>
            );
          })}
        </ul>
      ) : null}
      <ListedPicker {...rest} of={of} value={null} exclude={[...exclude, ...value]} onChange={(id) => (id === null ? undefined : onChange([...value, id]))} {...(disabled !== undefined ? { disabled } : {})} />
    </div>
  );
}
