// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, FramePages, Icon, Input, Mono } from '@mados/ui';
import { Check, Copy, Search } from 'lucide-react';
import { useContext, useState, type ComponentProps, type ReactNode } from 'react';

export function SectionHeader({ title, description, actions }: { title: string; description?: string; actions?: ReactNode }) {
  const named = useContext(FramePages).includes(title);
  if (named) {
    if (!actions && !description) return <h2 className="sr-only">{title}</h2>;
    return (
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="sr-only">{title}</h2>
        {description ? <p className="max-w-160 text-body text-text-muted">{description}</p> : null}
        {actions ? <div className="ms-auto flex flex-wrap items-center gap-2">{actions}</div> : null}
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-3 md:flex-row md:items-start md:justify-between md:gap-6">
      <div className="flex min-w-0 flex-col gap-1">
        <h2 className="text-title-lg text-text">{title}</h2>
        {description ? <p className="max-w-160 text-body text-text-muted">{description}</p> : null}
      </div>
      {actions ? <div className="flex flex-wrap items-center gap-2 md:shrink-0 md:flex-nowrap">{actions}</div> : null}
    </div>
  );
}

export interface SettingsSectionProps extends ComponentProps<'div'> {
  width?: 'form' | 'full';
}

export function SettingsSection({ width = 'full', className, ...props }: SettingsSectionProps) {
  return <div className={cn('flex min-w-0 flex-col gap-6', width === 'form' && 'max-w-200', className)} {...props} />;
}

export function SettingsColumns({ className, ...props }: ComponentProps<'div'>) {
  return <div className={cn('grid items-start gap-6 xl:grid-cols-2', className)} {...props} />;
}

export interface SettingsCardProps extends Omit<ComponentProps<'section'>, 'title'> {
  title?: ReactNode;
  description?: ReactNode;
  aside?: ReactNode;
  footer?: ReactNode;
}

export function SettingsCard({ title, description, aside, footer, className, children, ...props }: SettingsCardProps) {
  return (
    <section data-slot="settings-card" className={cn('flex min-w-0 flex-col *:not-data-[slot=notice]:px-0', className)} {...props}>
      {title || aside ? (
        <header className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b border-border pb-3">
          <div className="flex min-w-0 flex-1 basis-48 flex-col gap-1">
            {title ? <h3 className="text-heading text-text">{title}</h3> : null}
            {description ? <p className="text-small text-text-muted">{description}</p> : null}
          </div>
          {aside ? <div className="flex min-w-0 max-w-full shrink-0 flex-wrap items-center gap-2">{aside}</div> : null}
        </header>
      ) : null}
      {children}
      {footer ? <footer className="flex flex-wrap items-center justify-end gap-3 pt-4">{footer}</footer> : null}
    </section>
  );
}

export function SettingsCardBody({ className, ...props }: ComponentProps<'div'>) {
  return <div className={cn('grid gap-x-4 gap-y-5 py-5 sm:grid-cols-2', className)} {...props} />;
}

export interface SettingsFieldProps {
  label: ReactNode;
  htmlFor?: string | undefined;
  hint?: ReactNode;
  error?: ReactNode;
  aside?: ReactNode;
  half?: boolean;
  className?: string;
  children: ReactNode;
}

export function SettingsField({ label, htmlFor, hint, error, aside, half = false, className, children }: SettingsFieldProps) {
  return (
    <div data-slot="settings-field" className={cn('flex min-w-0 flex-col gap-2', half ? 'sm:col-span-1' : 'sm:col-span-2', className)}>
      <div className="flex min-h-5 items-center justify-between gap-2">
        {htmlFor ? (
          <label htmlFor={htmlFor} className="text-body-medium text-text">
            {label}
          </label>
        ) : (
          <span className="text-body-medium text-text">{label}</span>
        )}
        {aside}
      </div>
      {children}
      {hint ? <p className="text-small text-text-muted">{hint}</p> : null}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export function SettingsToggle({ control, label, hint, htmlFor, className }: { control: ReactNode; label: ReactNode; hint?: ReactNode; htmlFor?: string; className?: string }) {
  return (
    <div className={cn('flex items-start gap-3 sm:col-span-2', className)}>
      <span className="flex h-5 shrink-0 items-center">{control}</span>
      <div className="flex min-w-0 flex-col gap-1">
        {htmlFor ? (
          <label htmlFor={htmlFor} className="text-body-medium text-text">
            {label}
          </label>
        ) : (
          <span className="text-body-medium text-text">{label}</span>
        )}
        {hint ? <p className="text-small text-text-muted">{hint}</p> : null}
      </div>
    </div>
  );
}

export interface SettingsListProps extends ComponentProps<'div'> {
  toolbar?: ReactNode;
}

export function SettingsList({ toolbar, className, children, ...props }: SettingsListProps) {
  return (
    <div
      data-slot="settings-list"
      className={cn('flex min-w-0 flex-col', className)}
      {...props}
    >
      {toolbar ? <div className="flex flex-wrap items-center gap-3 pb-3">{toolbar}</div> : null}
      {children}
    </div>
  );
}

export function SettingsSearch({ label, value, onChange, className, ...props }: { label: string; value: string; onChange: (value: string) => void; className?: string } & Omit<ComponentProps<'input'>, 'value' | 'onChange'>) {
  return (
    <div className={cn('relative w-full sm:ms-auto sm:w-64', className)}>
      <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
      <Input type="search" className="ps-8" aria-label={label} placeholder={label} value={value} onChange={(e) => onChange(e.target.value)} {...props} />
    </div>
  );
}

export function CopyValue({ value, copyLabel, copiedLabel, wrap = false, className, ...props }: { value: string; copyLabel: string; copiedLabel: string; wrap?: boolean } & ComponentProps<'span'>) {
  const [copied, setCopied] = useState(false);
  return (
    <span className={cn('inline-flex min-w-0 items-center gap-1', wrap && 'items-start', className)} {...props}>
      <Mono className={cn('text-text-secondary', wrap ? 'break-all' : 'truncate')}>{value}</Mono>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={copied ? copiedLabel : copyLabel}
        onClick={() =>
          void navigator.clipboard.writeText(value).then(
            () => setCopied(true),
            () => undefined,
          )
        }
        onBlur={() => setCopied(false)}
      >
        <Icon icon={copied ? Check : Copy} size="sm" />
      </Button>
    </span>
  );
}
