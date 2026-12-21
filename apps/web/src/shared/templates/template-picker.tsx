// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { LayoutTemplate } from 'lucide-react';
import { useState, type ComponentProps } from 'react';
import { useApp } from '../../app-context.tsx';
import { TemplateFieldControl, type LibraryProps } from './template-field.tsx';
import { TemplateLibrary } from './template-library.tsx';

export function TemplatePickerButton({
  label,
  onChoose,
  testId,
  variant = 'secondary',
  size = 'md',
  disabled = false,
  ...library
}: LibraryProps & { label?: string; onChoose: (card: TemplateCard) => void; testId: string; variant?: 'primary' | 'secondary' | 'ghost'; size?: 'sm' | 'md'; disabled?: boolean }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button type="button" variant={variant} size={size} disabled={disabled} onClick={() => setOpen(true)} data-testid={testId}>
        <Icon icon={LayoutTemplate} size="sm" />
        {label ?? t('templates.picker.from')}
      </Button>
      <TemplateLibrary
        {...library}
        open={open}
        onClose={() => setOpen(false)}
        onChoose={(card) => {
          setOpen(false);
          onChoose(card);
        }}
      />
    </>
  );
}

export function TemplateField(props: Omit<ComponentProps<typeof TemplateFieldControl>, 'Library'>) {
  return <TemplateFieldControl {...props} Library={TemplateLibrary} />;
}
