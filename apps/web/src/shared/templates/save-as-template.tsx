// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Notice } from '@mados/ui';
import { LayoutTemplate } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../act.tsx';

export interface SaveAsTemplateProps<N extends ToolName> {
  defaultName: string;
  tool: N;
  input: (name: string) => ToolInput<N>;
  refresh?: readonly string[];
  children?: ReactNode;
  testPrefix: string;
  onSaved?: (saved: ToolOutput<N>) => void;
}

export function SaveAsTemplateDialog<N extends ToolName>({ open, onClose, defaultName, tool, input, refresh = [], children, testPrefix, onSaved }: SaveAsTemplateProps<N> & { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState(defaultName);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setName(defaultName);
      setError(null);
    }
  }
  const save = async () => {
    const named = name.trim();
    if (named === '') return;
    setSaving(true);
    setError(null);
    const saved = await act({
      tool,
      input: input(named),
      done: () => t('templates.save.done', { name: named }),
      refresh: ['templates.list', ...refresh],
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    setSaving(false);
    if (saved) {
      onClose();
      onSaved?.(saved);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('templates.save.title')} closeLabel={t('shell.close')} data-testid={`${testPrefix}-dialog`}>
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('templates.save.refused')} description={error} role="alert" data-testid={`${testPrefix}-error`} /> : null}
          <FieldRow label={t('templates.save.name')} htmlFor={`${testPrefix}-name`}>
            <Input id={`${testPrefix}-name`} autoFocus value={name} maxLength={200} onChange={(e) => setName(e.target.value)} data-testid={`${testPrefix}-name`} />
          </FieldRow>
          {children}
          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={saving || name.trim() === ''} data-testid={`${testPrefix}-save`}>
              {t('templates.save.submit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function SaveAsTemplateButton<N extends ToolName>({
  variant = 'ghost',
  disabled = false,
  iconOnly = false,
  ...props
}: SaveAsTemplateProps<N> & { variant?: 'primary' | 'secondary' | 'ghost'; disabled?: boolean; iconOnly?: boolean }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button
        type="button"
        variant={variant}
        size={iconOnly ? 'icon' : 'md'}
        disabled={disabled}
        onClick={() => setOpen(true)}
        aria-label={iconOnly ? t('templates.save.title') : undefined}
        title={iconOnly ? t('templates.save.title') : undefined}
        data-testid={props.testPrefix}
      >
        <Icon icon={LayoutTemplate} size="sm" />
        {iconOnly ? null : t('templates.save.title')}
      </Button>
      <SaveAsTemplateDialog {...props} open={open} onClose={() => setOpen(false)} />
    </>
  );
}
