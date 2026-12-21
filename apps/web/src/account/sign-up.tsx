// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice } from '@mados/ui';
import { type FormEvent, useMemo, useState } from 'react';
import { ToolCallError } from '../api/tools.ts';
import { visitorClient } from '../api/visitor.ts';
import { RELAY_SETUP_FLAG } from './relay-settings.tsx';
import { useApp } from '../app-context.tsx';
import { NotFound } from '../pages/not-found.tsx';
import { ProblemNotice, problemOf, SignInFrame, useSecondsLeft, type Problem } from './sign-in/frame.tsx';

interface FieldProps {
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  error: string | undefined;
  type?: 'text' | 'email' | 'password';
  autoComplete: string;
  autoFocus?: boolean;
  hint?: string;
}

function Field({ id, label, value, onChange, error, type = 'text', autoComplete, autoFocus = false, hint }: FieldProps) {
  const described = error ? `${id}-error` : hint ? `${id}-hint` : undefined;
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Input
        id={id}
        className="h-control-lg rounded-md text-message"
        name={id}
        type={type}
        autoComplete={autoComplete}
        autoFocus={autoFocus}
        required
        value={value}
        onChange={(e) => onChange(e.target.value)}
        aria-describedby={described}
        aria-invalid={error ? true : undefined}
      />
      {error ? (
        <p id={`${id}-error`} className="text-small text-danger">
          {error}
        </p>
      ) : hint ? (
        <p id={`${id}-hint`} className="text-small text-text-muted">
          {hint}
        </p>
      ) : null}
    </div>
  );
}

function useFormProblem() {
  const [problem, setProblem] = useState<Problem | null>(null);
  const seconds = useSecondsLeft(problem?.until ?? null);
  const general = problem !== null && (problem.until !== null || Object.keys(problem.fields).length === 0) ? problem : null;
  return { general, setProblem, seconds, field: (name: string) => problem?.fields[name] };
}

function goTo(next: string): void {
  window.location.assign(next);
}

export function FirstRunPage() {
  const { t } = useApp();
  const client = useMemo(() => visitorClient(null), []);
  const [setupToken, setSetupToken] = useState('');
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [closed, setClosed] = useState(false);
  const [next, setNext] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [providers, setProviders] = useState<'relay' | 'own'>('relay');
  const { general, setProblem, seconds, field } = useFormProblem();

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setProblem(null);
    try {
      const made = await client.call('accounts.first-run', { name: name.trim(), ownerEmail: email.trim(), password, setupToken: setupToken.trim() });
      const after = providers === 'relay' ? `${made.next.replace(/\/+$/, '')}/agency/settings/relay` : made.next;
      try {
        if (providers === 'relay') window.localStorage.setItem(RELAY_SETUP_FLAG, '1');
      } catch {
      }
      setNext(after);
      goTo(after);
    } catch (error) {
      if (error instanceof ToolCallError && (error.code === 'unknown_tool' || error.code === 'not_found')) setClosed(true);
      else setProblem(problemOf(error, t('signIn.failedDescription')));
    } finally {
      setBusy(false);
    }
  };

  if (closed) return <NotFound />;
  if (next !== null) {
    return (
      <SignInFrame title={t('firstRun.title')} testId="first-run">
        <Notice tone="success" title={t('signUp.ready')} data-testid="first-run-ready" />
        <Button asChild variant="primary" size="lg" className="w-full text-heading">
          <a href={next}>{t('signUp.open')}</a>
        </Button>
      </SignInFrame>
    );
  }
  return (
    <SignInFrame title={t('firstRun.title')} testId="first-run">
      <form className="flex flex-col gap-3" onSubmit={(e) => void submit(e)} noValidate>
        <Field id="first-run-setup-token" label={t('firstRun.setupToken')} value={setupToken} onChange={setSetupToken} error={field('setupToken')} type="password" autoComplete="off" autoFocus hint={t('firstRun.setupTokenHint')} />
        <Field id="first-run-name" label={t('signUp.business')} value={name} onChange={setName} error={field('name')} autoComplete="organization" />
        <Field id="first-run-email" label={t('signUp.email')} value={email} onChange={setEmail} error={field('ownerEmail')} type="email" autoComplete="email" />
        <Field id="first-run-password" label={t('signIn.password')} value={password} onChange={setPassword} error={field('password')} type="password" autoComplete="new-password" />
        <fieldset className="flex flex-col gap-2.5" data-testid="first-run-providers">
          <legend className="pb-1 text-small-medium text-text-secondary">{t('firstRun.providers')}</legend>
          {(['relay', 'own'] as const).map((choice) => (
            <label key={choice} className="flex cursor-pointer items-start gap-3 rounded-xl border border-border-strong bg-surface p-4 text-body text-text transition-colors hover:bg-hover has-checked:border-accent has-checked:bg-accent-soft has-checked:ring-1 has-checked:ring-accent">
              <input type="radio" name="first-run-providers" className="mt-1 accent-accent" checked={providers === choice} onChange={() => setProviders(choice)} data-testid={`first-run-providers-${choice}`} />
              <span className="flex flex-col gap-0.5">
                <span className="text-body-medium">{t(`firstRun.providers.${choice}`)}</span>
                <span className="text-small text-text-muted">{t(`firstRun.providers.${choice}Hint`)}</span>
              </span>
            </label>
          ))}
        </fieldset>
        <ProblemNotice problem={general} seconds={seconds} />
        <Button size="lg" className="w-full text-heading" type="submit" variant="primary" disabled={busy || !setupToken.trim() || !name.trim() || !email.trim() || password === ''} data-testid="first-run-submit">
          {busy ? t('signUp.making') : t('firstRun.submit')}
        </Button>
      </form>
    </SignInFrame>
  );
}
