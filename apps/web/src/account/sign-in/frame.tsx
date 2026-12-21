// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BrandMark, Notice, chosenAccent, cn } from '@mados/ui';
import { useEffect, useState, type ReactNode } from 'react';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { pageTitle } from '../../index.ts';

export function SignInFrame({ title, testId, children }: { title: string; testId: string; children: ReactNode }) {
  const { brand, t } = useApp();
  useEffect(() => {
    document.title = pageTitle(title, brand.name);
  }, [title, brand.name]);
  const product = brand.name === 'madOps' && brand.logoUrl === undefined;
  const own = !chosenAccent(brand.colours);
  return (
    <main className={cn('flex min-h-dvh flex-col bg-surface', own && 'palette-steel')} data-testid={testId}>
      <header className="flex items-center px-5 py-5 sm:px-10 sm:py-6">
        <span className="flex min-w-0 items-center gap-2.5">
          {product ? <img src="/marks/madops.svg" alt="" className="size-7" /> : <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />}
          <span className="truncate text-title-sm text-text">{brand.name}</span>
        </span>
      </header>
      <div className="flex flex-1 justify-center px-5 pt-4 pb-16 sm:px-10 sm:pt-16 lg:pt-24">
        <div className="flex w-full max-w-100 flex-col gap-4">
          <h1 className="pb-4 text-display-sm text-text sm:text-display">{title}</h1>
          {children}
          {testId === 'source-page' ? null : (
            <a href="/source" className="mt-8 self-start text-caption text-text-muted transition-colors hover:text-text-secondary" data-testid="source-footer">
              {t('source.link')}
            </a>
          )}
        </div>
      </div>
    </main>
  );
}

export interface Problem {
  message: string;
  fields: Record<string, string>;
  until: number | null;
}

export function problemOf(error: unknown, fallback: string): Problem {
  if (error instanceof ToolCallError && error.code !== 'network' && error.code !== 'internal') {
    const wait = error.code === 'quota_exceeded' ? (error.body.retryAfterSeconds ?? 60) : null;
    return { message: error.message, fields: error.fieldMessages(), until: wait === null ? null : Date.now() + wait * 1000 };
  }
  return { message: fallback, fields: {}, until: null };
}

export function useSecondsLeft(until: number | null): number {
  const [seconds, setSeconds] = useState(() => secondsUntil(until));
  useEffect(() => {
    setSeconds(secondsUntil(until));
    if (until === null) return;
    const timer = window.setInterval(() => {
      const next = secondsUntil(until);
      setSeconds(next);
      if (next === 0) window.clearInterval(timer);
    }, 1000);
    return () => window.clearInterval(timer);
  }, [until]);
  return seconds;
}

function secondsUntil(until: number | null): number {
  return until === null ? 0 : Math.max(0, Math.ceil((until - Date.now()) / 1000));
}

export function ProblemNotice({ problem, seconds }: { problem: Problem | null; seconds: number }) {
  const { t } = useApp();
  if (problem === null) return null;
  if (problem.until !== null) {
    const time = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
    return <Notice tone="warning" title={seconds > 0 ? t('signIn.paused', { time }) : t('signIn.pauseOver')} description={problem.message} data-testid="sign-in-paused" />;
  }
  return <Notice tone="danger" title={problem.message} data-testid="sign-in-problem" />;
}
