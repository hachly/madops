// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { RadioGroup as RadioGroupPrimitive } from 'radix-ui';
import { useState, type ReactNode } from 'react';
import { cn } from '../cn.ts';
import { Button } from './button.tsx';
import { Dialog, DialogContent } from './overlays.tsx';

export interface ScopeOption {
  value: string;
  label: ReactNode;
  description?: ReactNode;
}

export interface ScopeDialogProps {
  open: boolean;
  title: ReactNode;
  description?: ReactNode;
  options: readonly ScopeOption[];
  label: string;
  confirmLabel: string;
  cancelLabel: string;
  closeLabel: string;
  tone?: 'primary' | 'danger';
  busy?: boolean;
  children?: ReactNode | ((value: string) => ReactNode);
  onConfirm: (value: string) => void;
  onCancel: () => void;
  onCloseAutoFocus?: ((event: Event) => void) | undefined;
}

export function ScopeDialog({ open, title, description, options, label, confirmLabel, cancelLabel, closeLabel, tone = 'primary', busy = false, children, onConfirm, onCancel, onCloseAutoFocus }: ScopeDialogProps) {
  const first = options[0]?.value ?? '';
  const [picked, setPicked] = useState(first);
  const [seen, setSeen] = useState(false);
  if (open !== seen) {
    setSeen(open);
    if (open) setPicked(first);
  }
  const value = options.some((o) => o.value === picked) ? picked : first;
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onCancel())}>
      <DialogContent title={title} {...(description === undefined ? {} : { description })} closeLabel={closeLabel} {...(onCloseAutoFocus ? { onCloseAutoFocus } : {})} className="max-w-110" data-testid="scope-dialog">
        <RadioGroupPrimitive.Root value={value} onValueChange={setPicked} aria-label={label} className="flex flex-col gap-2" data-slot="scope-choices">
          {options.map((o) => (
            <RadioGroupPrimitive.Item
              key={o.value}
              value={o.value}
              className={cn(
                'flex min-w-0 items-start gap-3 rounded-md border border-border bg-surface p-3 text-start transition-colors hover:border-border-strong hover:bg-hover',
                'data-[state=checked]:border-accent data-[state=checked]:bg-accent-soft',
              )}
              data-testid={`scope-${o.value}`}
            >
              <span aria-hidden className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-full border border-border-strong bg-surface">
                <RadioGroupPrimitive.Indicator className="size-2 rounded-full bg-accent" />
              </span>
              <span className="flex min-w-0 flex-col gap-0.5">
                <span className="text-body-medium text-text">{o.label}</span>
                {o.description ? <span className="text-small text-text-muted">{o.description}</span> : null}
              </span>
            </RadioGroupPrimitive.Item>
          ))}
        </RadioGroupPrimitive.Root>
        {typeof children === 'function' ? children(value) : children}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onCancel} disabled={busy}>
            {cancelLabel}
          </Button>
          <Button variant={tone === 'danger' ? 'danger' : 'primary'} onClick={() => onConfirm(value)} disabled={busy || value === ''} data-testid="scope-confirm">
            {confirmLabel}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
