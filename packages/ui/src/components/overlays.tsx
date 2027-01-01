// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { X } from 'lucide-react';
import { Dialog as DialogPrimitive, DropdownMenu as MenuPrimitive, Popover as PopoverPrimitive, Tooltip as TooltipPrimitive } from 'radix-ui';
import type { ComponentProps, ReactNode } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';
import { Button } from './button.tsx';
import { FieldRowsStacked } from './data.tsx';

const SURFACE = 'border border-border bg-surface text-text';
const GLASS = 'glass border border-border text-text';
const PANE = 'glass-pane border border-border text-text';

export const Dialog = DialogPrimitive.Root;
export const DialogTrigger = DialogPrimitive.Trigger;
export const DialogClose = DialogPrimitive.Close;

function Overlay({ className, ...props }: ComponentProps<typeof DialogPrimitive.Overlay>) {
  return <DialogPrimitive.Overlay data-slot="overlay" className={cn('fixed inset-0 z-50 bg-text/15', className)} {...props} />;
}

interface PanelText {
  title: ReactNode;
  description?: ReactNode;
  hideHeader?: boolean;
  closeLabel: string;
}

function PanelHeader({ title, description, hideHeader, closeLabel, className }: PanelText & { className?: string }) {
  return (
    <div className={cn('flex items-start justify-between gap-3', hideHeader ? 'sr-only' : className)} data-panel-header="">
      <div className="flex min-w-0 flex-col gap-0.5">
        <DialogPrimitive.Title className="text-title-md text-text">{title}</DialogPrimitive.Title>
        {description ? (
          <DialogPrimitive.Description className="text-body text-text-muted">{description}</DialogPrimitive.Description>
        ) : (
          <DialogPrimitive.Description className="sr-only">{title}</DialogPrimitive.Description>
        )}
      </div>
      <DialogPrimitive.Close asChild>
        <Button variant="ghost" size="icon-sm" className="max-sm:size-11" aria-label={closeLabel}>
          <Icon icon={X} />
        </Button>
      </DialogPrimitive.Close>
    </div>
  );
}

function keepOpenForToast<E extends Event>(handler: ((event: E) => void) | undefined) {
  return (event: E) => {
    if (event.target instanceof Element && event.target.closest('[data-slot="toast"]')) event.preventDefault();
    handler?.(event);
  };
}

export interface DialogContentProps extends Omit<ComponentProps<typeof DialogPrimitive.Content>, 'title'>, PanelText {}

const FIRST_FIELD = [
  'input:not([type="hidden"]):not([type="checkbox"]):not([type="radio"]):not([type="button"]):not([type="submit"]):not([type="reset"]):not([type="file"]):not([type="range"]):not([type="color"]):not([readonly])',
  'textarea:not([readonly])',
  'select',
  'button[role="combobox"]',
  '[contenteditable="true"]',
].join(', ');

function reachable(field: HTMLElement, box: HTMLElement): boolean {
  if (field.matches(':disabled, [aria-disabled="true"]') || Number(field.getAttribute('tabindex') ?? 0) < 0) return false;
  const hidden = field.closest('[aria-hidden="true"], [inert], [hidden]');
  if (hidden && box.contains(hidden)) return false;
  return field.getClientRects().length > 0 && getComputedStyle(field).visibility !== 'hidden';
}

function focusField(box: HTMLElement): boolean {
  for (const field of box.querySelectorAll<HTMLElement>(FIRST_FIELD)) {
    if (!reachable(field, box)) continue;
    field.focus({ preventScroll: true });
    if (field.ownerDocument.activeElement === field) return true;
  }
  return false;
}

function atStart(box: HTMLElement): boolean {
  const at = box.ownerDocument.activeElement;
  return at === null || at === box || at === box.ownerDocument.body || (box.contains(at) && at.closest('[data-panel-header]') !== null);
}

function focusWhenDrawn(box: HTMLElement) {
  const stop = () => {
    observer.disconnect();
    box.removeEventListener('keydown', stop, true);
    box.removeEventListener('pointerdown', stop, true);
  };
  const observer = new MutationObserver(() => {
    if (!box.isConnected || !atStart(box) || focusField(box)) stop();
  });
  observer.observe(box, { childList: true, subtree: true, attributes: true, attributeFilter: ['disabled', 'aria-disabled', 'hidden', 'aria-hidden', 'inert', 'tabindex'] });
  box.addEventListener('keydown', stop, true);
  box.addEventListener('pointerdown', stop, true);
}

function focusFirstField(handler: ((event: Event) => void) | undefined) {
  return (event: Event) => {
    handler?.(event);
    const box = event.currentTarget;
    if (event.defaultPrevented || !(box instanceof HTMLElement)) return;
    if (focusField(box)) event.preventDefault();
    else focusWhenDrawn(box);
  };
}

export function DialogContent({ title, description, hideHeader, closeLabel, className, children, onInteractOutside, onOpenAutoFocus, ...props }: DialogContentProps) {
  return (
    <DialogPrimitive.Portal>
      <Overlay className="bg-text-secondary/60 backdrop-blur-lg" />
      <DialogPrimitive.Content
        data-slot="dialog"
        onInteractOutside={keepOpenForToast(onInteractOutside)}
        onOpenAutoFocus={focusFirstField(onOpenAutoFocus)}
        className={cn(
          'pointer-events-none! fixed inset-x-0 top-24 bottom-6 z-50 mx-auto flex max-w-140 flex-col docked:end-90',
          'max-sm:top-0 max-sm:bottom-0 max-sm:justify-end',
          className,
        )}
        {...props}
      >
        <div className={cn('pointer-events-auto flex max-h-full min-h-0 flex-col gap-5 overflow-y-auto rounded-xl p-6 shadow-dialog', 'max-sm:rounded-b-none max-sm:p-4', SURFACE)}>
          <PanelHeader title={title} description={description} hideHeader={hideHeader ?? false} closeLabel={closeLabel} className="sticky -top-6 z-10 -mx-6 -mt-6 border-b border-border bg-surface px-6 pt-6 pb-4 max-sm:-top-4 max-sm:-mx-4 max-sm:-mt-4 max-sm:px-4 max-sm:pt-4" />
          <FieldRowsStacked.Provider value={true}>{children}</FieldRowsStacked.Provider>
        </div>
      </DialogPrimitive.Content>
    </DialogPrimitive.Portal>
  );
}

export const Sheet = DialogPrimitive.Root;
export const SheetTrigger = DialogPrimitive.Trigger;

export interface SheetContentProps extends Omit<ComponentProps<typeof DialogPrimitive.Content>, 'title'>, PanelText {
  side?: 'start' | 'end';
  modal?: boolean;
}

export function SheetContent({ title, description, hideHeader, closeLabel, side = 'end', className, children, onInteractOutside, ...props }: SheetContentProps) {
  return (
    <DialogPrimitive.Portal>
      <Overlay />
      <DialogPrimitive.Content
        data-slot="sheet"
        onInteractOutside={keepOpenForToast(onInteractOutside)}
        className={cn(
          'fixed inset-y-0 z-50 flex w-100 max-w-full flex-col gap-4 overflow-y-auto p-4 md:inset-y-2 md:rounded-xl',
          PANE,
          side === 'end' ? 'end-0 max-md:border-y-0 max-md:border-e-0 md:end-2 docked:end-92' : 'start-0 max-md:border-y-0 max-md:border-s-0 md:start-2',
          className,
        )}
        {...props}
      >
        <PanelHeader title={title} description={description} hideHeader={hideHeader ?? false} closeLabel={closeLabel} className="sticky -top-4 z-10 -mx-4 -mt-4 border-b border-border bg-surface px-4 pt-4 pb-4" />
        {children}
      </DialogPrimitive.Content>
    </DialogPrimitive.Portal>
  );
}

export const Popover = PopoverPrimitive.Root;
export const PopoverTrigger = PopoverPrimitive.Trigger;
export const PopoverAnchor = PopoverPrimitive.Anchor;

export function PopoverContent({ className, align = 'end', sideOffset = 6, collisionPadding = 8, ...props }: ComponentProps<typeof PopoverPrimitive.Content>) {
  return (
    <PopoverPrimitive.Portal>
      <PopoverPrimitive.Content
        data-slot="popover"
        align={align}
        sideOffset={sideOffset}
        collisionPadding={collisionPadding}
        className={cn('z-50 max-h-(--radix-popover-content-available-height) w-80 max-w-(--radix-popover-content-available-width) overflow-y-auto rounded-lg p-3 outline-none', GLASS, className)}
        {...props}
      />
    </PopoverPrimitive.Portal>
  );
}

export const Menu = MenuPrimitive.Root;
export const MenuTrigger = MenuPrimitive.Trigger;
export const MenuGroup = MenuPrimitive.Group;

export function MenuContent({ className, align = 'end', sideOffset = 6, ...props }: ComponentProps<typeof MenuPrimitive.Content>) {
  return (
    <MenuPrimitive.Portal>
      <MenuPrimitive.Content
        data-slot="menu"
        align={align}
        sideOffset={sideOffset}
        className={cn('z-50 min-w-56 rounded-lg p-1', PANE, className)}
        {...props}
      />
    </MenuPrimitive.Portal>
  );
}

export function MenuItem({ className, ...props }: ComponentProps<typeof MenuPrimitive.Item>) {
  return (
    <MenuPrimitive.Item
      data-slot="menu-item"
      className={cn(
        'flex min-h-control cursor-default select-none items-center gap-2 rounded-mark px-2 py-1 text-body text-text [&_svg]:text-text-muted focus-visible:-outline-offset-2 data-disabled:pointer-events-none data-disabled:opacity-50 data-highlighted:bg-hover',
        className,
      )}
      {...props}
    />
  );
}

export function MenuLabel({ className, ...props }: ComponentProps<typeof MenuPrimitive.Label>) {
  return <MenuPrimitive.Label className={cn('px-2 py-1.5 text-caption-medium text-text-muted', className)} {...props} />;
}

export function MenuSeparator({ className, ...props }: ComponentProps<typeof MenuPrimitive.Separator>) {
  return <MenuPrimitive.Separator className={cn('-mx-1 my-1 h-px bg-border', className)} {...props} />;
}

export const TooltipProvider = TooltipPrimitive.Provider;

export interface TooltipProps {
  label: ReactNode;
  shortcut?: ReactNode;
  side?: ComponentProps<typeof TooltipPrimitive.Content>['side'];
  children: ReactNode;
}

export function Tooltip({ label, shortcut, side = 'bottom', children }: TooltipProps) {
  return (
    <TooltipPrimitive.Root>
      <TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Content
          data-slot="tooltip"
          side={side}
          sideOffset={6}
          className="z-50 flex items-center gap-2 rounded-xs bg-text px-2 py-1.5 text-small text-surface shadow-menu"
        >
          {label}
          {shortcut ? (
            <span dir="ltr" className="font-mono text-mono-kbd text-surface">
              {shortcut}
            </span>
          ) : null}
        </TooltipPrimitive.Content>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  );
}
