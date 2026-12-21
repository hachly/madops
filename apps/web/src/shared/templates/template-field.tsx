// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import { TEMPLATE_KINDS, typeNoun } from './registry.ts';
import type { TemplateLibrary, TemplateBrowserProps } from './template-library.tsx';

export type LibraryProps = Omit<TemplateBrowserProps, 'onChoose' | 'toolbar'> & { title?: string; description?: string };

export function TemplateFieldControl({
  Library,
  id,
  value,
  onChange,
  testId,
  placeholder,
  clearable = false,
  disabled = false,
  extra,
  ...library
}: LibraryProps & {
  Library: typeof TemplateLibrary;
  id?: string;
  value: TemplateCard | null;
  onChange: (card: TemplateCard | null) => void;
  testId: string;
  placeholder?: string;
  clearable?: boolean;
  disabled?: boolean;
  extra?: ReactNode;
}) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const kind = TEMPLATE_KINDS[value?.type ?? library.type];
  return (
    <div className="flex min-h-control items-center gap-2 rounded-sm border border-border-control bg-surface px-2 shadow-xs" data-testid={testId}>
      <Icon icon={kind.icon} size="sm" className="shrink-0 text-text-muted" />
      <div className="flex min-w-0 flex-1 flex-col py-1">
        <span id={id} className={value ? 'truncate text-body text-text' : 'truncate text-body text-text-placeholder'} data-testid={`${testId}-name`}>
          {value?.name ?? placeholder ?? t('templates.picker.none', { type: t(typeNoun(library.type)) })}
        </span>
        {value && extra ? <span className="truncate text-small text-text-muted">{extra}</span> : null}
      </div>
      {value && clearable ? (
        <Button type="button" size="icon-sm" variant="ghost" disabled={disabled} onClick={() => onChange(null)} aria-label={t('templates.picker.clear')} data-testid={`${testId}-clear`}>
          <Icon icon={X} size="sm" />
        </Button>
      ) : null}
      <Button type="button" size="sm" disabled={disabled} onClick={() => setOpen(true)} aria-describedby={id} data-testid={`${testId}-browse`}>
        {value ? t('templates.picker.change') : t('templates.picker.browse')}
      </Button>
      <Library
        {...library}
        open={open}
        onClose={() => setOpen(false)}
        onChoose={(card) => {
          setOpen(false);
          onChange(card);
        }}
      />
    </div>
  );
}
