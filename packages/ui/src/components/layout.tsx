// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import { Slot } from 'radix-ui';
import { createContext, useContext, type ComponentProps, type ReactNode } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';
import { Tooltip } from './overlays.tsx';

export interface NavGroupProps extends ComponentProps<'div'> {
  label?: ReactNode;
}

export function NavGroup({ label, className, children, ...props }: NavGroupProps) {
  return (
    <div data-slot="nav-group" role="group" className={cn('group/navgroup flex flex-col', className)} {...props}>
      {label ? (
        <div className="flex items-center gap-2 px-2 pt-4 pb-1 text-caption-medium text-text-muted group-data-collapsed/menu:sr-only">
          <span className="truncate">{label}</span>
        </div>
      ) : (
        <div aria-hidden className="py-2 group-first/navgroup:hidden">
          <div className="mx-2 h-px bg-border" />
        </div>
      )}
      {children}
    </div>
  );
}

export interface NavItemProps extends ComponentProps<'a'> {
  icon: LucideIcon;
  label: ReactNode;
  count?: number | undefined;
  current?: boolean;
  asChild?: boolean;
}

export const MenuCollapsed = createContext(false);

export function NavItem({ icon, label, count, current = false, asChild = false, className, children, ...props }: NavItemProps) {
  const Component = asChild ? Slot.Root : 'a';
  const collapsed = useContext(MenuCollapsed);
  const item = (
    <Component
      data-slot="nav-item"
      aria-current={current ? 'page' : undefined}
      className={cn(
        'group/nav relative flex h-nav-item shrink-0 items-center gap-2 rounded-mark px-2 text-body-medium text-text-secondary transition-colors hover:bg-hover hover:text-text',
        'aria-[current=page]:bg-selected aria-[current=page]:text-text-accent',
        'menu:rounded-mark menu:hover:bg-sidebar-control menu:aria-[current=page]:bg-sidebar-selected menu:aria-[current=page]:text-sidebar-selected-text menu:aria-[current=page]:shadow-raised',
        'group-data-collapsed/menu:justify-center group-data-collapsed/menu:px-0',
        className,
      )}
      {...props}
    >
      {asChild ? children : <NavItemBody icon={icon} label={label} count={count} />}
    </Component>
  );
  return collapsed ? (
    <Tooltip label={label} side="right">
      {item}
    </Tooltip>
  ) : (
    item
  );
}

export function NavItemBody({ icon, label, count }: Pick<NavItemProps, 'icon' | 'label' | 'count'>) {
  return (
    <>
      <Icon icon={icon} className="shrink-0" />
      <span className="min-w-0 flex-1 truncate group-data-collapsed/menu:sr-only">{label}</span>
      {count ? <span className="font-mono text-mono-small text-text-muted group-data-collapsed/menu:hidden">{count}</span> : null}
    </>
  );
}

export const FrameTitle = createContext<string | null>(null);

export const FramePages = createContext<readonly string[]>([]);

export interface PageHeaderProps extends Omit<ComponentProps<'header'>, 'title'> {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
}

export function PageHeader({ title, description: said, actions, className, ...props }: PageHeaderProps) {
  const frame = useContext(FrameTitle);
  const pages = useContext(FramePages);
  const shown = frame !== title && !(typeof title === 'string' && pages.includes(title));
  const description = shown || frame === null ? said : undefined;
  if (!shown && !description && !actions) return <h2 className="sr-only">{title}</h2>;
  return (
    <header
      data-slot="page-header"
      className={cn('flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 md:flex-nowrap md:px-6', frame !== null ? 'pt-4 pb-3' : 'pt-6 pb-4 md:pt-8 md:pb-5', className)}
      {...props}
    >
      <div className="flex min-w-0 flex-1 basis-48 flex-col gap-0.5">
        {!shown ? <h2 className="sr-only">{title}</h2> : frame !== null ? <h2 className="truncate text-title-sm text-text">{title}</h2> : <h1 className="truncate text-title-lg text-text md:text-title-xl">{title}</h1>}
        {description ? <p className="text-body text-text-muted">{description}</p> : null}
      </div>
      {actions ? <div className="flex max-w-full flex-wrap items-center gap-2 md:shrink-0 md:flex-nowrap">{actions}</div> : null}
    </header>
  );
}

export interface EmptyStateProps extends Omit<ComponentProps<'div'>, 'title'> {
  icon: LucideIcon;
  title: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  size?: 'card' | 'page';
}

export function EmptyState({ icon, title, description, action, size = 'card', className, ...props }: EmptyStateProps) {
  const page = size === 'page';
  return (
    <div data-slot="empty-state" className={cn('flex flex-col items-center justify-center text-center', page ? 'gap-6 px-6 py-20' : 'gap-3 px-6 py-10', className)} {...props}>
      <span className={cn('inline-flex items-center justify-center rounded-lg border border-border bg-surface text-text-secondary shadow-xs', page ? 'size-12' : 'size-10')}>
        <Icon icon={icon} className={page ? 'size-icon-lg' : undefined} />
      </span>
      <div className={cn('flex flex-col gap-1', page ? 'max-w-100' : 'max-w-90')}>
        <p className={page ? 'text-title-md text-text' : 'text-heading text-text'}>{title}</p>
        {description ? <p className={page ? 'text-heading text-text-muted' : 'text-body text-text-muted'}>{description}</p> : null}
      </div>
      {action}
    </div>
  );
}
