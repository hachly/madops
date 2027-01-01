// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Check, ChevronDown, Minus } from 'lucide-react';
import { Checkbox as CheckboxPrimitive, Select as SelectPrimitive, Switch as SwitchPrimitive } from 'radix-ui';
import type { ComponentProps, MouseEvent } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';

export const Select = SelectPrimitive.Root;
export const SelectValue = SelectPrimitive.Value;
export const SelectGroup = SelectPrimitive.Group;

export function SelectTrigger({ className, children, ...props }: ComponentProps<typeof SelectPrimitive.Trigger>) {
  return (
    <SelectPrimitive.Trigger
      data-slot="select-trigger"
      className={cn(
        'inline-flex h-control w-full min-w-0 items-center justify-between gap-2 rounded-md border border-border-strong bg-surface px-3 text-body text-text shadow-xs transition-colors focus-visible:border-accent focus-visible:shadow-focus focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-50 data-placeholder:text-text-placeholder',
        className,
      )}
      {...props}
    >
      <span className="truncate">{children}</span>
      <SelectPrimitive.Icon asChild>
        <Icon icon={ChevronDown} size="sm" className="text-text-muted" />
      </SelectPrimitive.Icon>
    </SelectPrimitive.Trigger>
  );
}

export function SelectContent({ className, children, position = 'popper', ...props }: ComponentProps<typeof SelectPrimitive.Content>) {
  return (
    <SelectPrimitive.Portal>
      <SelectPrimitive.Content
        data-slot="select-content"
        position={position}
        sideOffset={4}
        className={cn(
          'z-50 max-h-(--radix-select-content-available-height) min-w-(--radix-select-trigger-width) overflow-y-auto glass rounded-lg border border-border p-1 text-text',
          className,
        )}
        {...props}
      >
        <SelectPrimitive.Viewport>{children}</SelectPrimitive.Viewport>
      </SelectPrimitive.Content>
    </SelectPrimitive.Portal>
  );
}

export function SelectItem({ className, children, ...props }: ComponentProps<typeof SelectPrimitive.Item>) {
  return (
    <SelectPrimitive.Item
      data-slot="select-item"
      className={cn(
        'relative flex h-control cursor-default select-none items-center rounded-mark ps-7 pe-2 text-body focus-visible:-outline-offset-2 data-disabled:pointer-events-none data-disabled:opacity-50 data-highlighted:bg-hover',
        className,
      )}
      {...props}
    >
      <span className="absolute start-2 inline-flex items-center">
        <SelectPrimitive.ItemIndicator>
          <Icon icon={Check} size="sm" className="text-text-accent" />
        </SelectPrimitive.ItemIndicator>
      </span>
      <SelectPrimitive.ItemText>{children}</SelectPrimitive.ItemText>
    </SelectPrimitive.Item>
  );
}

function tapNearest(event: MouseEvent<HTMLButtonElement>) {
  if (event.detail === 0) return;
  const { clientX: x, clientY: y } = event;
  const away = (el: Element) => {
    const box = el.getBoundingClientRect();
    return Math.hypot(Math.max(box.left - x, 0, x - box.right), Math.max(box.top - y, 0, y - box.bottom));
  };
  let nearest: HTMLElement = event.currentTarget;
  let least = away(nearest);
  for (const el of document.elementsFromPoint(x, y)) {
    const area = el.closest<HTMLElement>('.tap-area');
    const control = area ?? el.closest('label')?.control;
    if (!control) break;
    const far = area ? away(area) : 0;
    if (far < least) [nearest, least] = [control, far];
  }
  if (nearest === event.currentTarget) return;
  event.preventDefault();
  event.stopPropagation();
  nearest.focus();
  nearest.click();
}

export function Switch({ className, ...props }: ComponentProps<typeof SwitchPrimitive.Root>) {
  return (
    <SwitchPrimitive.Root
      data-slot="switch"
      className={cn(
        'peer tap-area inline-flex h-5 w-9 shrink-0 items-center rounded-full pointer-coarse:relative border border-border-control bg-surface transition-colors disabled:cursor-not-allowed disabled:opacity-50 data-[state=checked]:border-accent data-[state=checked]:bg-accent',
        className,
      )}
      onClickCapture={tapNearest}
      {...props}
    >
      <SwitchPrimitive.Thumb
        className={cn(
          'pointer-events-none block size-3.5 rounded-full bg-border-control transition-transform',
          'translate-x-0.5 data-[state=checked]:translate-x-4.5 data-[state=checked]:bg-accent-text',
          'rtl:-translate-x-0.5 rtl:data-[state=checked]:-translate-x-4.5',
        )}
      />
    </SwitchPrimitive.Root>
  );
}

const checkboxStyle = 'peer tap-area inline-flex size-checkbox shrink-0 items-center pointer-coarse:relative justify-center rounded-sm border-width-control border-border-control bg-surface text-accent-text transition-colors disabled:cursor-not-allowed disabled:opacity-50 data-[state=checked]:border-accent data-[state=checked]:bg-accent data-[state=indeterminate]:border-accent data-[state=indeterminate]:bg-accent';

export function RowCheckbox({ checked, onCheckedChange, ...props }: {
  checked: boolean;
  onCheckedChange: (next: boolean) => void;
  'aria-label': string;
  tabIndex?: number;
}) {
  return (
    <button
      type="button"
      role="checkbox"
      aria-checked={checked}
      data-state={checked ? 'checked' : 'unchecked'}
      value="on"
      data-slot="checkbox"
      className={checkboxStyle}
      onKeyDown={(event) => { if (event.key === 'Enter') event.preventDefault(); }}
      onClickCapture={tapNearest}
      onClick={() => onCheckedChange(!checked)}
      {...props}
    >
      {checked && <span data-state="checked" className="pointer-events-none"><Icon icon={Check} size="xs" strong /></span>}
    </button>
  );
}

export function Checkbox({ className, ...props }: ComponentProps<typeof CheckboxPrimitive.Root>) {
  return (
    <CheckboxPrimitive.Root
      data-slot="checkbox"
      className={cn(checkboxStyle, className)}
      onClickCapture={tapNearest}
      {...props}
    >
      <CheckboxPrimitive.Indicator>
        <Icon icon={props.checked === 'indeterminate' ? Minus : Check} size="xs" strong />
      </CheckboxPrimitive.Indicator>
    </CheckboxPrimitive.Root>
  );
}
