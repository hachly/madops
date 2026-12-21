// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cva, type VariantProps } from 'class-variance-authority';
import { Slot } from 'radix-ui';
import type { ComponentProps } from 'react';
import { cn } from '../cn.ts';

export const buttonStyles = cva(
  'inline-flex shrink-0 select-none items-center justify-center gap-1.5 whitespace-nowrap rounded-md text-control transition-colors disabled:pointer-events-none disabled:opacity-50 [&_svg]:shrink-0',
  {
    variants: {
      variant: {
        primary: 'bg-primary text-primary-text shadow-xs hover:bg-primary/90',
        secondary: 'border border-border bg-surface text-text shadow-xs hover:bg-hover',
        ghost: 'text-text-secondary hover:bg-hover hover:text-text',
        danger: 'border border-border bg-surface text-danger shadow-xs hover:bg-danger-soft',
      },
      size: {
        md: 'h-control px-2.5',
        sm: 'h-control-sm px-2 text-control-sm',
        lg: 'h-control-lg px-4',
        icon: 'size-control',
        'icon-sm': 'size-control-sm pointer-coarse:size-control',
      },
    },
    defaultVariants: { variant: 'secondary', size: 'md' },
  },
);

export interface ButtonProps extends ComponentProps<'button'>, VariantProps<typeof buttonStyles> {
  asChild?: boolean;
}

export function Button({ className, variant, size, asChild = false, type, ...props }: ButtonProps) {
  const Component = asChild ? Slot.Root : 'button';
  return (
    <Component
      data-slot="button"
      className={cn(buttonStyles({ variant, size }), className)}
      {...(asChild ? {} : { type: type ?? 'button' })}
      {...props}
    />
  );
}
