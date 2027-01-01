// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ArrowDown, ArrowUp, ChevronsUpDown, CircleAlert, CircleCheck, Info, LoaderCircle, X } from 'lucide-react';
import { Portal } from 'radix-ui';
import { createContext, useContext, type ComponentProps, type ReactNode } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';
import { Button } from './button.tsx';

export interface TableProps extends ComponentProps<'table'> {
  phone?: readonly number[];
}

export function Table({ phone, className, ...props }: TableProps) {
  return (
    <div data-slot="table-scroll" className="max-w-full max-md:overflow-x-auto">
      <table data-slot="table" data-phone={phone?.join(' ')} className={cn('w-full border-separate border-spacing-0 text-body', className)} {...props} />
    </div>
  );
}

export function TableHeader({ className, ...props }: ComponentProps<'thead'>) {
  return <thead data-slot="table-header" className={cn('sticky top-0 z-10 bg-surface', className)} {...props} />;
}

export function TableBody(props: ComponentProps<'tbody'>) {
  return <tbody data-slot="table-body" {...props} />;
}

export interface TableRowProps extends ComponentProps<'tr'> {
  selected?: boolean;
}

export function TableRow({ selected = false, className, ...props }: TableRowProps) {
  return (
    <tr
      data-slot="table-row"
      aria-selected={selected || undefined}
      className={cn(
        'group h-row bg-surface transition-colors hover:bg-hover focus-visible:bg-hover focus-visible:-outline-offset-2 aria-selected:bg-selected',
        className,
      )}
      {...props}
    />
  );
}

export function TableCell({ className, ...props }: ComponentProps<'td'>) {
  return <td data-slot="table-cell" className={cn('h-row max-w-80 truncate border-b border-border px-3 align-middle', className)} {...props} />;
}

export interface TableHeadProps extends ComponentProps<'th'> {
  sort?: 'none' | 'asc' | 'desc' | undefined;
  onSort?: (() => void) | undefined;
}

export function TableHead({ sort, onSort, className, children, ...props }: TableHeadProps) {
  const ariaSort = sort === 'asc' ? 'ascending' : sort === 'desc' ? 'descending' : sort === 'none' ? 'none' : undefined;
  return (
    <th
      data-slot="table-head"
      scope="col"
      aria-sort={ariaSort}
      className={cn('h-table-header border-b border-border px-3 text-start align-middle text-table-head whitespace-nowrap text-text-muted', className)}
      {...props}
    >
      {onSort ? (
        <button type="button" onClick={onSort} className="tap-area -mx-1 inline-flex items-center gap-1 rounded-sm px-1 hover:text-text pointer-coarse:relative">
          {children}
          <Icon icon={sort === 'asc' ? ArrowUp : sort === 'desc' ? ArrowDown : ChevronsUpDown} size="xs" strong className={cn(sort === 'none' && 'opacity-50')} />
        </button>
      ) : (
        children
      )}
    </th>
  );
}

export interface BulkBarProps extends ComponentProps<'div'> {
  label: ReactNode;
  actions: ReactNode;
  actionsClassName?: string;
}

export function BulkBar({ label, actions, actionsClassName, className, children, ...props }: BulkBarProps) {
  return (
    <div
      data-slot="bulk-bar"
      role="toolbar"
      className={cn('flex min-h-card-header flex-wrap items-center gap-x-3 gap-y-1 rounded-md border border-accent-border bg-accent-soft px-3 py-1', className)}
      {...props}
    >
      <span className="text-heading text-text">{label}</span>
      {children}
      <span className="h-5 w-px bg-accent-border" aria-hidden />
      <div className={cn('flex flex-wrap items-center gap-1', actionsClassName)}>{actions}</div>
    </div>
  );
}

export const tagColours = ['blue', 'green', 'orange', 'teal', 'pink', 'sand'] as const;
export type TagColour = (typeof tagColours)[number];

const TAG_COLOURS: Record<TagColour, string> = {
  blue: 'bg-avatar-1-bg text-avatar-1-text',
  green: 'bg-avatar-2-bg text-avatar-2-text',
  orange: 'bg-avatar-3-bg text-avatar-3-text',
  teal: 'bg-avatar-4-bg text-avatar-4-text',
  pink: 'bg-avatar-5-bg text-avatar-5-text',
  sand: 'bg-avatar-6-bg text-avatar-6-text',
};

export function isTagColour(value: unknown): value is TagColour {
  return typeof value === 'string' && (tagColours as readonly string[]).includes(value);
}

export interface TagProps extends ComponentProps<'span'> {
  removeLabel?: string | undefined;
  onRemove?: (() => void) | undefined;
  colour?: string | null | undefined;
}

export function Tag({ removeLabel, onRemove, colour, className, children, ...props }: TagProps) {
  return (
    <span
      data-slot="tag"
      data-colour={isTagColour(colour) ? colour : undefined}
      className={cn(
        'inline-flex h-tag max-w-full items-center gap-1 rounded-mark px-2 text-tag',
        isTagColour(colour) ? TAG_COLOURS[colour] : 'bg-chip text-text-secondary',
        className,
      )}
      {...props}
    >
      <span className="truncate">{children}</span>
      {onRemove && removeLabel ? (
        <button type="button" onClick={onRemove} aria-label={removeLabel} className="tap-area -me-0.5 inline-flex rounded-xs text-text-muted hover:text-text pointer-coarse:relative">
          <Icon icon={X} size="xs" strong />
        </button>
      ) : null}
    </span>
  );
}

export interface CardProps extends Omit<ComponentProps<'section'>, 'title'> {
  title?: ReactNode;
  actions?: ReactNode;
}

export function Card({ title, actions, className, children, ...props }: CardProps) {
  return (
    <section data-slot="card" className={cn('flex min-w-0 flex-col rounded-xl border border-border bg-surface flat:rounded-none flat:border-0 flat:border-b flat:bg-transparent flat:last:border-b-0', className)} {...props}>
      {title || actions ? (
        <header className="flex min-h-card-header shrink-0 items-center justify-between gap-2 px-4">
          <h2 className="truncate text-heading text-text">{title}</h2>
          {actions ? <div className="flex shrink-0 items-center gap-1">{actions}</div> : null}
        </header>
      ) : null}
      {children}
    </section>
  );
}

export interface FieldRowProps extends Omit<ComponentProps<'div'>, 'title'> {
  label: ReactNode;
  htmlFor?: string | undefined;
  error?: ReactNode;
}

export const FieldRowsStacked = createContext(false);

export function FieldRow({ label, htmlFor, error, className, children, ...props }: FieldRowProps) {
  const stacked = useContext(FieldRowsStacked);
  const labelClass = stacked ? 'text-body-medium text-text' : 'col-span-2 flex min-h-control min-w-0 items-center text-small text-text-muted';
  const text = stacked ? label : <span className="truncate">{label}</span>;
  return (
    <div data-slot="field-row" className={cn(stacked ? 'flex flex-col gap-1.5' : 'grid grid-cols-5 items-start gap-x-3 gap-y-1 py-1', className)} {...props}>
      {htmlFor ? (
        <label htmlFor={htmlFor} className={labelClass}>
          {text}
        </label>
      ) : (
        <span className={labelClass}>{text}</span>
      )}
      <div className={stacked ? 'min-w-0' : 'col-span-3 min-w-0'}>
        {children}
        {error ? (
          <p role="alert" className="pt-1 text-small text-danger">
            {error}
          </p>
        ) : null}
      </div>
    </div>
  );
}

export function Textarea({ className, ...props }: ComponentProps<'textarea'>) {
  return (
    <textarea
      data-slot="textarea"
      className={cn(
        'min-h-20 w-full min-w-0 resize-y rounded-md border border-border-strong bg-surface px-3 py-2 text-body text-text shadow-xs transition-colors focus-visible:border-accent focus-visible:shadow-focus focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-50 readonly:resize-none readonly:bg-chip readonly:not-focus-visible:border-border readonly:not-focus-visible:shadow-none aria-invalid:border-danger',
        className,
      )}
      {...props}
    />
  );
}

export function Skeleton({ className, ...props }: ComponentProps<'span'>) {
  return <span data-slot="skeleton" aria-hidden className={cn('block h-3 animate-pulse rounded-sm bg-hover', className)} {...props} />;
}

const NOTICE_TONES = {
  info: { icon: Info, className: 'border-border bg-surface-subtle text-text', iconClass: 'text-text-muted' },
  danger: { icon: CircleAlert, className: 'border-border bg-danger-soft text-text', iconClass: 'text-danger' },
  warning: { icon: CircleAlert, className: 'border-border bg-warning-soft text-text', iconClass: 'text-warning' },
  success: { icon: CircleCheck, className: 'border-border bg-success-soft text-text', iconClass: 'text-success' },
} as const;

export interface NoticeProps extends Omit<ComponentProps<'div'>, 'title'> {
  tone?: keyof typeof NOTICE_TONES;
  title: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  busy?: boolean;
}

export function Notice({ tone = 'info', title, description, action, busy, className, ...props }: NoticeProps) {
  const style = NOTICE_TONES[tone];
  return (
    <div
      data-slot="notice"
      role={tone === 'danger' ? 'alert' : 'status'}
      className={cn('flex flex-wrap items-start gap-2 rounded-md border px-3 py-2', style.className, className)}
      {...props}
    >
      <Icon icon={busy ? LoaderCircle : style.icon} size="sm" className={cn('mt-0.5 shrink-0', style.iconClass, busy && 'animate-spin')} />
      <div className="flex min-w-0 flex-1 basis-64 flex-col gap-0.5">
        <p className="text-body-medium wrap-anywhere">{title}</p>
        {description ? <p className="text-body text-text-secondary wrap-anywhere">{description}</p> : null}
      </div>
      {action ? <div className="max-w-full shrink-0">{action}</div> : null}
    </div>
  );
}

export interface ToastProps extends ComponentProps<'div'> {
  message: ReactNode;
  actionLabel?: string | undefined;
  onAction?: (() => void) | undefined;
  closeLabel: string;
  onClose: () => void;
  tone?: 'neutral' | 'danger';
}

export function Toast({ message, actionLabel, onAction, closeLabel, onClose, tone = 'neutral', className, ...props }: ToastProps) {
  return (
    <Portal.Root asChild>
      <div
        data-slot="toast"
        role="status"
        aria-live="polite"
        className={cn(
          'pointer-events-auto fixed inset-x-0 bottom-6 z-60 mx-auto flex w-fit max-w-100 docked:end-90 max-sm:inset-x-2 max-sm:top-1 max-sm:bottom-auto max-sm:w-auto items-center gap-2 rounded-md border border-border bg-surface py-2 ps-3 pe-2 text-text shadow-menu',
          className,
        )}
        {...props}
      >
        <Icon icon={tone === 'danger' ? CircleAlert : Info} size="md" className={cn('shrink-0', tone === 'danger' ? 'text-danger' : 'text-text-accent')} />
        <span className="min-w-0 flex-1 text-body wrap-anywhere">{message}</span>
        {actionLabel && onAction ? (
          <button type="button" onClick={onAction} className="tap-area shrink-0 rounded-sm px-1 text-body-medium text-text-accent hover:underline pointer-coarse:relative">
            {actionLabel}
          </button>
        ) : null}
        <Button variant="ghost" size="icon-sm" className="pointer-coarse:size-control" aria-label={closeLabel} onClick={onClose}>
          <Icon icon={X} size="sm" />
        </Button>
      </div>
    </Portal.Root>
  );
}
