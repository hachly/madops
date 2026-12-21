// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BrandMark, Icon, Input, Label, chosenAccent, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ArrowLeft } from 'lucide-react';
import { type ClipboardEvent, type KeyboardEvent, type ReactNode, type RefObject, useEffect, useRef } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Social } from './draft.ts';

function Wordmark() {
  const { brand } = useApp();
  const product = brand.name === 'madOps' && brand.logoUrl === undefined;
  return (
    <span className="flex min-w-0 items-center gap-2.5" data-testid="sign-up-brand">
      {product ? <img src="/marks/madops.svg" alt="" className="size-7" /> : <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />}
      <span className="truncate text-title-sm text-text">{brand.name}</span>
    </span>
  );
}

export function Shell({ children, signIn = true }: { children: ReactNode; signIn?: boolean }) {
  const { t, brand } = useApp();
  const own = !chosenAccent(brand.colours);
  return (
    <main className={cn('flex min-h-dvh flex-col bg-surface', own && 'palette-steel')}>
      <header className="flex items-center justify-between gap-4 px-5 py-5 sm:px-10 sm:py-6">
        <Wordmark />
        {signIn ? (
          <span className="shrink-0 text-body text-text-secondary">
            <span className="hidden sm:inline">{t('signUpPage.haveWorkspace')} </span>
            <Link to="/sign-in" className="text-body-medium text-text hover:underline" data-testid="sign-up-sign-in">
              {t('signUpPage.signIn')}
            </Link>
          </span>
        ) : null}
      </header>
      <div className="flex flex-1 justify-center px-5 pt-4 pb-16 sm:px-10 sm:pt-16 lg:pt-24">
        <div className="flex w-full max-w-100 flex-col">{children}</div>
      </div>
    </main>
  );
}

export function StepHead({ title, lead, back, onBack, testId }: { title: string; lead?: ReactNode; back?: string; onBack?: () => void; testId: string }) {
  const { t } = useApp();
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (document.activeElement === document.body || document.activeElement === null) heading.current?.focus({ preventScroll: true });
  }, [testId]);
  return (
    <div className="flex flex-col pb-8">
      {onBack ? (
        <div className="flex min-h-6 items-center pb-6">
          <button type="button" onClick={onBack} className="-ms-1 inline-flex min-h-6 items-center gap-1.5 rounded-sm px-1 text-body text-text-secondary transition-colors hover:text-text" data-testid="sign-up-back">
            <Icon icon={ArrowLeft} size="sm" />
            {back ?? t('signUpFlow.back')}
          </button>
        </div>
      ) : null}
      <h1 ref={heading} tabIndex={-1} className="text-display-sm text-text outline-none sm:text-display" data-testid={testId}>
        {title}
      </h1>
      {lead ? <p className="pt-3 text-message text-text-secondary">{lead}</p> : null}
    </div>
  );
}

export function Field({
  id,
  label,
  value,
  onChange,
  onBlur,
  error,
  hint,
  type = 'text',
  autoComplete,
  autoFocus = false,
  suffix,
  inputRef,
}: {
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  onBlur?: () => void;
  error?: string | null | undefined;
  hint?: ReactNode;
  type?: 'text' | 'email';
  autoComplete: string;
  autoFocus?: boolean;
  suffix?: string;
  inputRef?: RefObject<HTMLInputElement | null>;
}) {
  const described = error ? `${id}-error` : hint ? `${id}-hint` : undefined;
  const input = (
    <Input
      ref={inputRef}
      id={id}
      name={id}
      type={type}
      autoComplete={autoComplete}
      autoFocus={autoFocus}
      {...(type === 'email' ? { inputMode: 'email' as const, autoCapitalize: 'none', spellCheck: false } : {})}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onBlur}
      aria-invalid={error ? true : undefined}
      aria-describedby={described}
      className={cn('h-control-lg rounded-md text-message', suffix !== undefined && 'rounded-e-none')}
      data-testid={id}
    />
  );
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      {suffix === undefined ? (
        input
      ) : (
        <div className="flex items-stretch">
          {input}
          <span className="inline-flex shrink-0 items-center rounded-e-md border border-s-0 border-border-strong bg-chip px-3 font-code text-small text-text-secondary">{suffix}</span>
        </div>
      )}
      {error ? (
        <p id={`${id}-error`} className="text-small text-danger" role="alert" data-testid={`${id}-error`}>
          {error}
        </p>
      ) : hint ? (
        <div id={`${id}-hint`} className="text-small text-text-secondary">
          {hint}
        </div>
      ) : null}
    </div>
  );
}

export function CodeInput({ value, onChange, onComplete, invalid, disabled, label }: { value: string; onChange: (value: string) => void; onComplete: (code: string) => void; invalid: boolean; disabled: boolean; label: string }) {
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    input.current?.focus();
  }, []);
  const take = (raw: string) => {
    const digits = raw.replace(/\D/g, '').slice(0, 6);
    onChange(digits);
    if (digits.length === 6) onComplete(digits);
  };
  const cells = Array.from({ length: 6 }, (_, i) => value[i] ?? '');
  const caret = Math.min(value.length, 5);
  return (
    <div className="group relative" onClick={() => input.current?.focus()}>
      <input
        ref={input}
        aria-label={label}
        aria-invalid={invalid || undefined}
        inputMode="numeric"
        autoComplete="one-time-code"
        pattern="[0-9]*"
        maxLength={6}
        disabled={disabled}
        value={value}
        onChange={(e) => take(e.target.value)}
        onPaste={(e: ClipboardEvent<HTMLInputElement>) => {
          e.preventDefault();
          take(e.clipboardData.getData('text'));
        }}
        onKeyDown={(e: KeyboardEvent<HTMLInputElement>) => {
          if (e.key === 'Enter' && value.length === 6) onComplete(value);
        }}
        className="absolute inset-0 z-10 h-full w-full cursor-text opacity-0 disabled:cursor-not-allowed"
        data-testid="sign-up-code"
      />
      <div className="flex gap-4" aria-hidden="true">
        {[cells.slice(0, 3), cells.slice(3)].map((group, g) => (
          <div key={g} className="grid flex-1 grid-cols-3 gap-2">
            {group.map((digit, j) => {
              const i = g * 3 + j;
              return (
                <span
                  key={i}
                  className={cn(
                    'flex h-13 items-center justify-center rounded-md border bg-surface font-code text-title-lg text-text tabular-nums shadow-xs transition-colors',
                    invalid ? 'border-danger' : 'border-border-strong',
                    !invalid && i === caret && 'group-focus-within:border-accent group-focus-within:shadow-focus',
                    disabled && 'opacity-50',
                  )}
                >
                  {digit}
                </span>
              );
            })}
          </div>
        ))}
      </div>
    </div>
  );
}

export function ProviderMark({ provider }: { provider: Social }) {
  if (provider !== 'apple') return <img src={`/marks/${provider}.svg`} alt="" className="size-4.5" />;
  return (
    <svg viewBox="0 0 18 18" className="size-4.5 fill-current" aria-hidden="true">
      <path d="M14.94 9.56c-.02-2.04 1.67-3.02 1.74-3.07-.95-1.39-2.43-1.58-2.95-1.6-1.25-.13-2.45.74-3.09.74-.64 0-1.62-.72-2.67-.7a3.95 3.95 0 0 0-3.33 2.03c-1.42 2.47-.36 6.12 1.02 8.12.68.98 1.48 2.08 2.53 2.04 1.02-.04 1.4-.66 2.63-.66 1.23 0 1.58.66 2.65.64 1.1-.02 1.79-.99 2.46-1.98a8.6 8.6 0 0 0 1.11-2.29 3.56 3.56 0 0 1-2.1-3.27ZM12.92 3.55A3.6 3.6 0 0 0 13.75.94a3.7 3.7 0 0 0-2.38 1.23 3.45 3.45 0 0 0-.85 2.5 3.06 3.06 0 0 0 2.4-1.12Z" />
    </svg>
  );
}
