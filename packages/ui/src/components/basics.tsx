// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cva, type VariantProps } from 'class-variance-authority';
import { UserRound, type LucideIcon } from 'lucide-react';
import { Label as LabelPrimitive, Separator as SeparatorPrimitive } from 'radix-ui';
import type { ComponentProps } from 'react';
import { cn } from '../cn.ts';
import { avatarSlot, initials } from '../theme/avatar.ts';
import { iconStroke } from '../tokens.generated.ts';

export function Input({ className, type = 'text', ...props }: ComponentProps<'input'>) {
  return (
    <input
      data-slot="input"
      type={type}
      className={cn(
        'h-control w-full min-w-0 rounded-md border border-border-strong bg-surface px-3 text-body text-text shadow-xs transition-colors focus-visible:border-accent focus-visible:shadow-focus focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-50 readonly:bg-chip readonly:not-focus-visible:border-border readonly:not-focus-visible:shadow-none aria-invalid:border-danger',
        className,
        type === 'time' && 'min-w-32',
      )}
      {...props}
    />
  );
}

export function Label({ className, ...props }: ComponentProps<typeof LabelPrimitive.Root>) {
  return <LabelPrimitive.Root data-slot="label" className={cn('text-body-medium text-text', className)} {...props} />;
}

export function Separator({ className, orientation = 'horizontal', ...props }: ComponentProps<typeof SeparatorPrimitive.Root>) {
  return (
    <SeparatorPrimitive.Root
      data-slot="separator"
      orientation={orientation}
      className={cn('shrink-0 bg-border', orientation === 'horizontal' ? 'h-px w-full' : 'h-full w-px', className)}
      {...props}
    />
  );
}

export function Kbd({ className, ...props }: ComponentProps<'kbd'>) {
  return (
    <kbd
      data-slot="kbd"
      dir="ltr"
      className={cn(
        'inline-flex h-5 min-w-5 items-center justify-center rounded-xs border border-border bg-kbd px-1 font-mono text-mono-kbd text-text-muted',
        className,
      )}
      {...props}
    />
  );
}

export const badgeStyles = cva('inline-flex h-badge min-w-badge max-w-full shrink-0 items-center justify-center gap-1 overflow-hidden whitespace-nowrap rounded-mark px-1.5 text-small-medium tabular-nums', {
  variants: {
    tone: {
      neutral: 'bg-chip text-text-secondary',
      accent: 'bg-accent-soft text-text-accent',
      danger: 'bg-danger-soft text-danger',
      warning: 'bg-warning-soft text-warning',
      success: 'bg-success-soft text-success',
    },
  },
  defaultVariants: { tone: 'neutral' },
});

export function Badge({ className, tone, onPointerEnter, ...props }: ComponentProps<'span'> & VariantProps<typeof badgeStyles>) {
  return (
    <span
      data-slot="badge"
      className={cn(badgeStyles({ tone }), className)}
      onPointerEnter={(e) => {
        const el = e.currentTarget;
        if (props.title === undefined) el.title = el.scrollWidth > el.clientWidth ? (el.textContent ?? '') : '';
        onPointerEnter?.(e);
      }}
      {...props}
    />
  );
}

export function Mono({ className, children, ...props }: ComponentProps<'span'>) {
  return (
    <span data-slot="mono" className={cn('font-mono text-mono', className)} {...props}>
      <bdi>{children}</bdi>
    </span>
  );
}

const ICON_SIZES = { xs: 'size-icon-xs', sm: 'size-icon-sm', md: 'size-icon-md' } as const;

export interface IconProps extends Omit<ComponentProps<LucideIcon>, 'ref' | 'size'> {
  icon: LucideIcon;
  size?: keyof typeof ICON_SIZES;
  strong?: boolean;
}

export function Icon({ icon: Glyph, size = 'md', strong = false, className, ...props }: IconProps) {
  return (
    <Glyph
      aria-hidden={props['aria-label'] ? undefined : true}
      strokeWidth={strong ? iconStroke.strong : iconStroke.default}
      className={cn(ICON_SIZES[size], className)}
      {...props}
    />
  );
}

const AVATAR_COLOURS = [
  'bg-avatar-1-bg text-avatar-1-text',
  'bg-avatar-2-bg text-avatar-2-text',
  'bg-avatar-3-bg text-avatar-3-text',
  'bg-avatar-4-bg text-avatar-4-text',
  'bg-avatar-5-bg text-avatar-5-text',
  'bg-avatar-6-bg text-avatar-6-text',
] as const;

const AVATAR_SIZES = {
  18: 'size-avatar-18 text-mono-tag',
  22: 'size-avatar-22 text-caption-medium',
  28: 'size-avatar-28 text-caption-medium',
  30: 'size-avatar-30 text-caption-medium',
  32: 'size-avatar-32 text-small-medium',
  34: 'size-avatar-34 text-small-medium',
  44: 'size-avatar-44 text-body-medium',
  48: 'size-avatar-48 text-body-medium',
} as const;

export interface AvatarProps extends ComponentProps<'span'> {
  name: string;
  size?: keyof typeof AVATAR_SIZES;
  src?: string | null | undefined;
}

export function Avatar({ name, size = 28, src, className, ...props }: AvatarProps) {
  return (
    <span
      data-slot="avatar"
      role="img"
      aria-label={name}
      className={cn('relative inline-flex shrink-0 select-none items-center justify-center overflow-hidden rounded-full', AVATAR_SIZES[size], AVATAR_COLOURS[avatarSlot(name) - 1], className)}
      {...props}
    >
      {initials(name) ? <span aria-hidden>{initials(name)}</span> : <UserRound aria-hidden className="size-1/2" strokeWidth={iconStroke.default} />}
      {src ? (
        <img
          src={src}
          alt=""
          aria-hidden
          data-slot="avatar-photo"
          className="absolute inset-0 size-full object-cover data-loaded:bg-surface"
          onLoad={(event) => {
            event.currentTarget.hidden = false;
            event.currentTarget.dataset['loaded'] = '';
          }}
          onError={(event) => {
            event.currentTarget.hidden = true;
          }}
        />
      ) : null}
    </span>
  );
}

export interface BrandMarkProps extends ComponentProps<'span'> {
  name: string;
  logoUrl?: string | undefined;
  darkLogoUrl?: string | undefined;
}

export interface BrandLogoProps {
  name: string;
  logoUrl: string;
  darkLogoUrl?: string | undefined;
  className?: string | undefined;
}

export function BrandLogo({ name, logoUrl, darkLogoUrl, className }: BrandLogoProps) {
  if (darkLogoUrl) {
    return (
      <>
        <img src={logoUrl} alt={name} className={cn(className, 'dark:hidden')} />
        <img src={darkLogoUrl} alt={name} className={cn(className, 'hidden dark:block')} />
      </>
    );
  }
  return <img src={logoUrl} alt={name} className={cn(className, 'light dark:rounded-sm dark:bg-surface dark:px-1 dark:py-0.5')} />;
}

export function BrandMark({ name, logoUrl, darkLogoUrl, className, ...props }: BrandMarkProps) {
  if (logoUrl) {
    return (
      <span data-slot="brand-mark" className={cn('inline-flex h-avatar-22 items-center', className)} {...props}>
        <BrandLogo name={name} logoUrl={logoUrl} darkLogoUrl={darkLogoUrl} className="h-avatar-22 w-auto" />
      </span>
    );
  }
  return (
    <span
      data-slot="brand-mark"
      role="img"
      aria-label={name}
      className={cn('inline-flex size-avatar-22 shrink-0 items-center justify-center rounded-mark bg-text text-caption-medium text-bg', className)}
      {...props}
    >
      <span aria-hidden>{Array.from(name.trim())[0]?.toLocaleUpperCase() ?? ''}</span>
    </span>
  );
}
