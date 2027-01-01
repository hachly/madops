// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Combobox, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useApp } from '../app-context.tsx';
import { isTextLevel, modelName, type ListedModel, type TextLevel } from './models.ts';

export const SEARCH_FROM = 9;
const DEFAULT = 'default';

const nameBeside = (id: string, models: readonly ListedModel[]) => (models.some((m) => m.name === modelName(id)) ? id : modelName(id));

type ModelSelectProps = { id: string; value: string; models: readonly ListedModel[]; onChange: (model: ListedModel) => void };

export function ModelSelect(props: ModelSelectProps) {
  const { t } = useApp();
  const { id, value, models } = props;
  const gone = value !== '' && models.length > 0 && !models.some((m) => m.id === value);
  return (
    <>
      <Models {...props} />
      {gone ? <p className="text-small text-text-secondary" data-testid={`${id}-gone`}>{t('ai.model.gone', { model: nameBeside(value, models) })}</p> : null}
    </>
  );
}

function Models({ id, value, models, onChange }: ModelSelectProps) {
  const { t } = useApp();
  const listed = models.some((m) => m.id === value) || value === '' ? models : [{ id: value, name: nameBeside(value, models), levels: [] }, ...models];
  const pick = (next: string | null) => {
    const model = models.find((m) => m.id === next);
    if (model && model.id !== value) onChange(model);
  };
  if (listed.length >= SEARCH_FROM) {
    return (
      <Combobox
        id={id}
        testId={id}
        value={value || null}
        onValueChange={pick}
        options={listed.map((m) => ({ id: m.id, label: m.name, keywords: [m.id], ...(m.recommended ? { hint: t('ai.builder.recommended') } : {}) }))}
        text={{ label: t('ai.builder.brain'), placeholder: t('ai.builder.pick'), search: t('ai.model.search'), empty: t('ai.model.none') }}
      />
    );
  }
  return (
    <Select value={value} onValueChange={pick}>
      <SelectTrigger id={id} data-testid={id}>
        <SelectValue placeholder={t('ai.builder.pick')}>{listed.find((m) => m.id === value)?.name}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        {listed.map((m) => (
          <SelectItem key={m.id} value={m.id} data-testid={`${id}-${m.id}`}>
            <span className="flex items-center gap-1.5">
              {m.name}
              {m.recommended ? <Badge tone="accent">{t('ai.builder.recommended')}</Badge> : null}
            </span>
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export function LevelSelect({ id, value, levels, onChange }: { id: string; value: TextLevel | null; levels: readonly string[]; onChange: (level: TextLevel | null) => void }) {
  const { t } = useApp();
  return (
    <Select value={value ?? DEFAULT} onValueChange={(next) => onChange(isTextLevel(next) ? next : null)}>
      <SelectTrigger id={id} data-testid={id}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={DEFAULT}>{t('ai.level.default')}</SelectItem>
        {levels.filter(isTextLevel).map((level) => (
          <SelectItem key={level} value={level} data-testid={`${id}-${level}`}>
            {t(`ai.level.${level}`)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
