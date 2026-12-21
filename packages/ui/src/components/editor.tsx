// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ArrowLeft, ChevronRight, type LucideIcon } from 'lucide-react';
import { RadioGroup as RadioGroupPrimitive, Tabs as TabsPrimitive } from 'radix-ui';
import type { ComponentProps, ReactNode } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';
import { Button } from './button.tsx';
import { FieldRowsStacked } from './data.tsx';

export interface EditorSection {
  id: string;
  label: string;
  icon?: LucideIcon;
  unsaved?: boolean;
  content: ReactNode;
}

export interface EditorPageProps extends Omit<ComponentProps<'div'>, 'title'> {
  title: ReactNode;
  titleExtra?: ReactNode;
  backLabel: string;
  onBack: () => void;
  actions?: ReactNode;
  sections: readonly EditorSection[];
  value: string;
  onValueChange: (id: string) => void;
  navLabel: string;
  unsavedLabel: string;
  banner?: ReactNode;
}

export function EditorPage({ title, titleExtra, backLabel, onBack, actions, sections, value, onValueChange, navLabel, unsavedLabel, banner, className, ...props }: EditorPageProps) {
  return (
    <div data-slot="editor-page" className={cn('flex min-h-0 min-w-0 flex-col', className)} {...props}>
      <div className="sticky top-0 z-10 flex shrink-0 flex-col bg-surface" data-testid="editor-bar">
      <header className="flex min-h-14 shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border py-2">
        <Button variant="ghost" size="icon" aria-label={backLabel} onClick={onBack} data-testid="editor-back">
          <Icon icon={ArrowLeft} className="rtl:-scale-x-100" />
        </Button>
        <div className="flex min-w-0 flex-1 basis-40 items-center gap-2">
          <h2 className="truncate text-title-sm text-text">{title}</h2>
          {titleExtra}
        </div>
        {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
      </header>
      {banner ? <div className="py-2">{banner}</div> : null}
      </div>
      <TabsPrimitive.Root value={value} onValueChange={onValueChange} orientation="vertical" className="flex min-h-0 flex-1 flex-col md:flex-row">
        <TabsPrimitive.List
          aria-label={navLabel}
          className="scrollbar-quiet flex shrink-0 gap-1 overflow-x-auto border-b border-border py-2 md:sticky md:top-14 md:w-56 md:flex-col md:self-start md:overflow-x-visible md:border-b-0 md:py-4 md:pe-3"
          data-testid="editor-nav"
        >
          {sections.map((s) => (
            <TabsPrimitive.Trigger
              key={s.id}
              value={s.id}
              onMouseDown={(event) => {
                if (event.button !== 0 || event.ctrlKey || event.metaKey) return;
                event.preventDefault();
                onValueChange(s.id);
              }}
              className={cn(
                'flex h-nav-item shrink-0 items-center gap-2 rounded-mark px-2 text-start text-body-medium whitespace-nowrap text-text-secondary transition-colors hover:bg-hover hover:text-text',
                'data-[state=active]:bg-selected data-[state=active]:text-text',
              )}
              data-testid={`editor-nav-${s.id}`}
            >
              {s.icon ? <Icon icon={s.icon} className="shrink-0" /> : null}
              <span className="min-w-0 flex-1 truncate">{s.label}</span>
              {s.unsaved ? (
                <>
                  <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-accent" />
                  <span className="sr-only">{unsavedLabel}</span>
                </>
              ) : null}
            </TabsPrimitive.Trigger>
          ))}
        </TabsPrimitive.List>
        {sections.map((s) => (
          <TabsPrimitive.Content key={s.id} value={s.id} forceMount className="min-w-0 flex-1 py-4 data-[state=inactive]:hidden md:border-s md:border-border md:ps-8 md:py-6" data-flat data-testid={`editor-section-${s.id}`}>
            <FieldRowsStacked.Provider value={true}>
              <div className="flex max-w-200 flex-col">
                <h3 className="pb-2 text-title-sm text-text">{s.label}</h3>
                {s.content}
              </div>
            </FieldRowsStacked.Provider>
          </TabsPrimitive.Content>
        ))}
      </TabsPrimitive.Root>
    </div>
  );
}

export interface EditorGroupProps extends Omit<ComponentProps<'section'>, 'title'> {
  title?: ReactNode;
  description?: ReactNode;
  aside?: ReactNode;
}

export function EditorGroup({ title, description, aside, className, children, ...props }: EditorGroupProps) {
  return (
    <section data-slot="editor-group" className={cn('flex min-w-0 flex-col gap-4 border-b border-border py-6 last:border-b-0', className)} {...props}>
      {title || aside ? (
        <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
          <div className="flex min-w-0 flex-1 basis-48 flex-col gap-1">
            {title ? <h4 className="text-heading text-text">{title}</h4> : null}
            {description ? <p className="text-small text-text-muted">{description}</p> : null}
          </div>
          {aside ? <div className="flex shrink-0 items-center gap-2">{aside}</div> : null}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export interface ChoiceCardOption {
  value: string;
  icon: LucideIcon;
  title: string;
  description?: string;
  example?: string;
  disabled?: boolean;
  aside?: ReactNode;
}

export interface ChoiceCardsProps extends Omit<ComponentProps<'div'>, 'onChange' | 'defaultValue' | 'dir'> {
  options: readonly ChoiceCardOption[];
  value: string | null;
  onValueChange: (value: string) => void;
  label: string;
  rows?: boolean;
  itemTestId?: (value: string) => string;
}

export function ChoiceCards({ options, value, onValueChange, label, rows, itemTestId, className, ...props }: ChoiceCardsProps) {
  const testIdOf = itemTestId ?? ((v: string) => `choice-${v}`);
  if (rows) {
    return (
      <RadioGroupPrimitive.Root value={value ?? ''} onValueChange={onValueChange} aria-label={label} className={cn('flex flex-col gap-1', className)} data-slot="choice-cards" {...props}>
        {options.map((o) => (
          <RadioGroupPrimitive.Item
            key={o.value}
            value={o.value}
            disabled={o.disabled === true}
            className={cn(
              'flex min-w-0 items-center gap-3 rounded-md border border-border bg-surface px-3 py-2 text-start transition-colors enabled:hover:border-border-strong enabled:hover:bg-hover',
              'data-[state=checked]:border-accent data-[state=checked]:bg-accent-soft disabled:cursor-default disabled:opacity-60',
            )}
            data-testid={testIdOf(o.value)}
          >
            <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-chip text-text-secondary">
              <Icon icon={o.icon} size="sm" />
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="text-body-medium text-text">{o.title}</span>
              {o.example ?? o.description ? <span className="text-small text-text-secondary">{o.example ?? o.description}</span> : null}
            </span>
            <Icon icon={ChevronRight} size="sm" className="shrink-0 text-text-muted" />
          </RadioGroupPrimitive.Item>
        ))}
      </RadioGroupPrimitive.Root>
    );
  }
  return (
    <RadioGroupPrimitive.Root
      value={value ?? ''}
      onValueChange={onValueChange}
      aria-label={label}
      className={cn('grid gap-3 sm:grid-cols-2 lg:grid-cols-3', className)}
      data-slot="choice-cards"
      {...props}
    >
      {options.map((o) => {
        const card = (
          <RadioGroupPrimitive.Item
            key={o.value}
            value={o.value}
            disabled={o.disabled === true}
            className={cn(
              'flex min-w-0 flex-col items-start gap-2 rounded-lg border border-border bg-surface p-4 text-start transition-colors enabled:hover:border-border-strong enabled:hover:bg-hover',
              'data-[state=checked]:border-accent data-[state=checked]:bg-accent-soft disabled:cursor-default disabled:opacity-60',
              o.aside ? 'h-full pb-10' : '',
            )}
            data-testid={testIdOf(o.value)}
          >
            <span className="inline-flex size-8 items-center justify-center rounded-md bg-chip text-text-secondary">
              <Icon icon={o.icon} />
            </span>
            <span className="text-heading text-text">{o.title}</span>
            {o.description ? <span className="text-small text-text-secondary">{o.description}</span> : null}
            {o.example ? <span className="text-small text-text-muted">{o.example}</span> : null}
          </RadioGroupPrimitive.Item>
        );
        return o.aside ? (
          <div key={o.value} className="relative min-w-0">
            {card}
            <div className="absolute start-4 bottom-3 text-small">{o.aside}</div>
          </div>
        ) : (
          card
        );
      })}
    </RadioGroupPrimitive.Root>
  );
}
