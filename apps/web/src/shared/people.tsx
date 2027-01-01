// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Combobox, Tag, type ComboboxOption } from '@mados/ui';
import { useMemo, useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useWholeList } from './pages.tsx';

export interface Person {
  id: string;
  name: string;
  email: string;
  status: 'active' | 'removed';
}

export function usePeople(scope: 'all' | 'active' | 'left' | 'none' = 'all'): { people: readonly Person[]; loading: boolean; namesLoading: boolean; namesRead: boolean; byId: (id: string) => Person | undefined } {
  const active = useWholeList('users.list', 'users', scope === 'none' ? null : {});
  const removed = useWholeList('users.list', 'users', scope === 'all' ? { removed: true } : scope === 'left' ? { holding: true } : null);
  return useMemo(() => {
    const people = [...active.rows, ...removed.rows.filter((u) => u.status === 'removed')];
    const map = new Map(people.map((p) => [p.id, p]));
    const namesLoading = scope !== 'none' && (active.loading || (scope !== 'active' && removed.loading));
    const namesRead = active.complete && (scope === 'active' || removed.complete);
    return { people, loading: active.loading, namesLoading, namesRead, byId: (id: string) => map.get(id) };
  }, [active.rows, active.loading, active.complete, removed.rows, removed.loading, removed.complete, scope]);
}

export function PersonName({ userId }: { userId: string }) {
  const { t } = useApp();
  const { session } = useApi();
  const self = userId === session.userId;
  const { byId, loading } = usePeople(self ? 'none' : 'all');
  if (self) return <span>{t('shared.person.you')}</span>;
  const person = byId(userId);
  if (!person && loading) return <span aria-busy="true" />;
  return <span>{person ? (person.status === 'removed' ? t('shared.person.removed', { name: person.name }) : person.name) : t('shared.person.someone')}</span>;
}

export interface PersonPickerProps {
  value: string | null;
  onChange: (userId: string | null, name?: string) => void;
  label: string;
  clearable?: boolean;
  disabled?: boolean;
  id?: string;
  exclude?: readonly string[];
  className?: string;
  placeholder?: string;
  unresolvedValueLabel?: string;
  withLeft?: boolean;
  onCalendar?: readonly string[];
}

export function PersonPicker({ value, onChange, label, clearable = false, disabled, id, exclude, className, placeholder, unresolvedValueLabel, withLeft = false, onCalendar }: PersonPickerProps) {
  const { t } = useApp();
  const { session } = useApi();
  const [opened, setOpened] = useState(false);
  const { people, loading, byId } = usePeople(value !== null && !opened ? 'all' : opened && withLeft ? 'left' : value !== null ? 'all' : opened ? 'active' : 'none');
  const options = useMemo<ComboboxOption[]>(
    () =>
      people
        .filter((p) => (withLeft || p.status === 'active') && !(exclude ?? []).includes(p.id))
        .map((p) => ({
          id: p.id,
          label: p.id === session.userId ? t('shared.person.youNamed', { name: p.name }) : p.status === 'removed' ? t('shared.person.removed', { name: p.name }) : p.name,
          hint: p.email,
          keywords: [p.email],
          lead: <Avatar name={p.name} size={22} />,
          ...(onCalendar?.length && !onCalendar.includes(p.id) ? { section: t('shared.person.notOnCalendar') } : {}),
        })),
    [people, session.userId, t, exclude, withLeft, onCalendar],
  );
  const valueLabel = value ? byId(value)?.name ?? unresolvedValueLabel : undefined;
  return (
    <Combobox
      {...(id ? { id } : {})}
      options={options}
      value={value}
      onOpen={() => setOpened(true)}
      onValueChange={(id) => onChange(id, id === null ? undefined : byId(id)?.name)}
      loading={loading}
      {...(valueLabel ? { valueLabel } : {})}
      {...(disabled !== undefined ? { disabled } : {})}
      {...(className !== undefined ? { className } : {})}
      text={{
        label,
        placeholder: placeholder ?? t('shared.person.placeholder'),
        search: t('shared.person.search'),
        empty: t('shared.person.empty'),
        loading: t('shared.loading'),
        ...(clearable ? { clear: t('shared.person.clear') } : {}),
      }}
    />
  );
}

export interface PeoplePickerProps {
  value: readonly string[];
  onChange: (userIds: string[]) => void;
  label: string;
  disabled?: boolean;
  id?: string;
  exclude?: readonly string[];
}

export function PeoplePicker({ value, onChange, label, disabled, id, exclude = [] }: PeoplePickerProps) {
  const { t } = useApp();
  const { byId, namesLoading } = usePeople(value.length ? 'all' : 'none');
  return (
    <div className="flex flex-col gap-1">
      {value.length > 0 ? (
        <ul className="flex flex-wrap gap-1" aria-label={label} data-testid="people-chosen">
          {value.map((userId) => {
            const person = byId(userId);
            const pending = !person && namesLoading;
            const name = person?.name ?? t(pending ? 'shared.loading' : 'shared.person.someone');
            return (
              <li key={userId} data-user-id={userId}>
                <Tag aria-busy={pending || undefined} {...(disabled || pending ? {} : { removeLabel: t('shared.person.remove', { name }), onRemove: () => onChange(value.filter((v) => v !== userId)) })}>{name}</Tag>
              </li>
            );
          })}
        </ul>
      ) : null}
      <PersonPicker
        {...(id ? { id } : {})}
        label={label}
        value={null}
        exclude={[...value, ...exclude]}
        onChange={(userId) => {
          if (userId !== null && !value.includes(userId)) onChange([...value, userId]);
        }}
        {...(disabled !== undefined ? { disabled } : {})}
      />
    </div>
  );
}
