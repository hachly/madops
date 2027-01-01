// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Check } from 'lucide-react';
import { Tabs as TabsPrimitive } from 'radix-ui';
import { type ComponentProps, useEffect, useRef } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';

export const Tabs = TabsPrimitive.Root;

export function TabsList({ className, ...props }: ComponentProps<typeof TabsPrimitive.List>) {
  const list = useRef<HTMLDivElement>(null);
  const openAt = useRef<number | null>(null);
  useEffect(() => {
    const open = list.current?.querySelector<HTMLElement>('[data-state=active]') ?? null;
    if (list.current === null || open === null || open.offsetLeft === openAt.current) return;
    openAt.current = open.offsetLeft;
    list.current.scrollLeft += Math.max(0, open.getBoundingClientRect().right - list.current.getBoundingClientRect().right);
  });
  return <TabsPrimitive.List ref={list} data-slot="tabs-list" className={cn('flex min-h-10 items-end gap-4 border-b border-border max-md:max-w-full max-md:overflow-x-auto max-md:overflow-y-hidden max-md:pb-px max-md:scrollbar-none', className)} {...props} />;
}

export function TabsTrigger({ className, ...props }: ComponentProps<typeof TabsPrimitive.Trigger>) {
  return (
    <TabsPrimitive.Trigger
      data-slot="tabs-trigger"
      className={cn(
        '-mb-px inline-flex h-control shrink-0 items-center gap-1.5 whitespace-nowrap border-b-2 border-transparent px-1 text-body-medium text-text-muted transition-colors hover:text-text disabled:pointer-events-none disabled:opacity-50 data-[state=active]:border-text data-[state=active]:text-text',
        className,
      )}
      {...props}
    />
  );
}

export function TabsContent({ className, ...props }: ComponentProps<typeof TabsPrimitive.Content>) {
  return <TabsPrimitive.Content data-slot="tabs-content" className={cn(className)} {...props} />;
}

export interface StepperProps {
  steps: readonly string[];
  current: number;
  label: string;
  className?: string;
}

export function Stepper({ steps, current, label, className }: StepperProps) {
  return (
    <ol data-slot="stepper" aria-label={label} className={cn('flex flex-wrap items-center gap-2', className)}>
      {steps.map((name, i) => {
        const state = i < current ? 'done' : i === current ? 'current' : 'next';
        return (
          <li key={name} aria-current={state === 'current' ? 'step' : undefined} className="flex items-center gap-2">
            <span
              className={cn(
                'inline-flex size-avatar-22 shrink-0 items-center justify-center rounded-full border font-mono text-mono-badge',
                state === 'done' && 'border-accent bg-accent text-accent-text',
                state === 'current' && 'border-accent text-text-accent',
                state === 'next' && 'border-border-strong text-text-muted',
              )}
            >
              {state === 'done' ? <Icon icon={Check} size="xs" aria-hidden /> : i + 1}
            </span>
            <span className={cn('text-body', state === 'next' ? 'text-text-muted' : 'text-text')}>{name}</span>
            {i < steps.length - 1 ? <span aria-hidden className="h-px w-6 bg-border-strong" /> : null}
          </li>
        );
      })}
    </ol>
  );
}
