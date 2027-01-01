// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { FieldRow, Input } from '@mados/ui';
import { useApp } from '../../app-context.tsx';

export const WITH = 'with';

export function bookingLink(cal: { link: string; customSlug?: string | null }): string {
  return cal.customSlug ? cal.link.replace(/[^/]*$/, cal.customSlug) : cal.link;
}

export function customSlugInput(typed: string): string | null {
  const name = typed.trim().toLowerCase();
  return name === '' ? null : name;
}

export function CustomLinkField({ id, value, onChange, error }: { id: string; value: string; onChange: (value: string) => void; error: string | null }) {
  const { t } = useApp();
  return (
    <FieldRow label={t('calendars.customLink.label')} htmlFor={id} error={error}>
      <div className="flex min-w-0 flex-col gap-1 sm:flex-row sm:items-center sm:gap-2">
        <span className="max-w-full truncate font-mono text-mono-small text-text-muted sm:max-w-64">{`${window.location.host}/book/`}</span>
        <Input
          id={id}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder={t('calendars.customLink.placeholder')}
          className="w-full min-w-0 sm:flex-1 font-mono text-mono-small"
          aria-invalid={error ? true : undefined}
          data-testid={`${id}-input`}
          autoComplete="off"
          spellCheck={false}
        />
      </div>
    </FieldRow>
  );
}
