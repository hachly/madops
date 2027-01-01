// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FormField } from '@mados/shared/form-fields';
import { holds, patternMatches, shows } from '@mados/shared/form-fields';
import { isEmail, own } from '@mados/shared';
import { Button, Checkbox, cn, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useEffect, useLayoutEffect, useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Translate } from '../../i18n/translator.ts';

export type Answers = Record<string, unknown>;
export interface Problem {
  path: string;
  message: string;
}

const MOST_TILES = 12;
const LETTERS = 'ABCDEFGHIJKL';
const NO_ANSWER = new Set<FormField['type']>(['content', 'file', 'payment', 'calculated']);
const NO_PROBLEM_SHOWN = new Set<FormField['type']>([...NO_ANSWER, 'hidden']);
const ADDRESS_PARTS = [
  { part: 'lines', autocomplete: 'street-address' },
  { part: 'city', autocomplete: 'address-level2' },
  { part: 'region', autocomplete: 'address-level1' },
  { part: 'postalCode', autocomplete: 'postal-code' },
  { part: 'country', autocomplete: 'country-name' },
] as const;
type AddressPart = (typeof ADDRESS_PARTS)[number]['part'];

export interface QuestionsFormProps {
  fields: readonly FormField[];
  value: Readonly<Answers>;
  onChange: (answers: Answers) => void;
  problems?: readonly Problem[];
  pathOf?: (key: string) => string;
  submit?: { label?: string; busy?: boolean; onSubmit: (answers: Answers) => void };
  idPrefix?: string;
  disabled?: boolean;
  className?: string;
  optionLabel?: (field: FormField, option: string) => string;
  lettered?: boolean;
}

const fieldsPath = (key: string) => `fields.${key}`;

function empty(value: unknown): boolean {
  if (value === undefined || value === null || value === false || (typeof value === 'string' && value.trim() === '')) return true;
  if (Array.isArray(value)) return value.length === 0;
  if (typeof value === 'object') return Object.values(value).every((v) => empty(Array.isArray(v) ? v.filter((x) => !empty(x)) : v));
  return false;
}

export function isRequired(field: FormField, answers: Readonly<Answers>): boolean {
  if (field.type === 'hidden' || NO_ANSWER.has(field.type)) return false;
  return field.required === true || (field.requiredWhen !== undefined && holds(field.requiredWhen, answers));
}

export function startingAnswers(fields: readonly FormField[], address?: URLSearchParams): Answers {
  const answers: Answers = {};
  for (const field of fields) {
    if (field.type === 'consent' && field.consent?.checkedByDefault === true) answers[field.key] = true;
    if (field.type === 'hidden' && address) {
      const given = address.get(field.prefillFrom ?? field.key);
      if (given !== null) answers[field.key] = given;
    }
  }
  return answers;
}

export function answersToSend(fields: readonly FormField[], answers: Readonly<Answers>): Answers {
  const sent: Answers = {};
  for (const field of fields) {
    if (NO_ANSWER.has(field.type) || !shows(field, fields, answers)) continue;
    const value = own(answers, field.key);
    if (empty(value)) continue;
    sent[field.key] = typeof value === 'string' ? value.trim() : value;
  }
  return sent;
}

export function checkAnswers(fields: readonly FormField[], answers: Readonly<Answers>, t: Translate, pathOf: (key: string) => string = fieldsPath): Problem[] {
  const problems: Problem[] = [];
  for (const field of fields) {
    if (!shows(field, fields, answers)) continue;
    const value = own(answers, field.key);
    if (empty(value)) {
      if (isRequired(field, answers)) problems.push({ path: pathOf(field.key), message: t('shared.questions.answerRequired') });
    } else if (field.type === 'email' && typeof value === 'string' && !isEmail(value.trim())) problems.push({ path: pathOf(field.key), message: t('shared.questions.answerNotEmail') });
    else if (!patternMatches(field, value)) problems.push({ path: pathOf(field.key), message: t('shared.questions.answerNotFormat') });
  }
  return problems;
}

const NO_PROBLEMS: readonly Problem[] = [];
const sameOption = (_field: FormField, option: string) => option;

export function QuestionsForm(props: QuestionsFormProps) {
  const { fields, value, onChange, problems = NO_PROBLEMS, pathOf = fieldsPath, submit, idPrefix = 'question', disabled = false, className, optionLabel = sameOption, lettered = true } = props;
  const { t } = useApp();
  const [found, setFound] = useState<readonly Problem[]>([]);
  const [given, setGiven] = useState(problems);
  const [changed, setChanged] = useState<ReadonlySet<string>>(new Set());
  if (given !== problems) {
    setGiven(problems);
    setChanged(new Set());
  }
  const at = (key: string) => {
    const path = pathOf(key);
    return (p: Problem) => p.path === path || p.path.startsWith(`${path}.`);
  };
  const messagesOf = (key: string) => {
    const path = pathOf(key);
    const said = changed.has(key) ? found : [...found, ...problems];
    return [...new Set(said.filter((p) => p.path === path || p.path.startsWith(`${path}.`)).map((p) => p.message))];
  };
  const [clashing, setClashing] = useState<ReadonlySet<string>>(new Set());
  const idOf = (key: string) => (clashing.has(key) ? `q-${idPrefix}-${key}` : `${idPrefix}-${key}`);
  useLayoutEffect(() => {
    const clash = fields.filter((f) => !clashing.has(f.key) && document.querySelectorAll(`[id="${idPrefix}-${f.key}"]`).length > 1).map((f) => f.key);
    if (clash.length > 0) setClashing(new Set([...clashing, ...clash]));
  });
  const set = (key: string, next: unknown) => {
    const copy: Answers = { ...value };
    if (next === undefined) delete copy[key];
    else copy[key] = next;
    setFound((was) => was.filter((p) => !at(key)(p)));
    setChanged((was) => new Set(was).add(key));
    onChange(copy);
  };
  const focusFirst = (list: readonly Problem[]) => {
    const first = fields.find((f) => shows(f, fields, value) && list.some(at(f.key)));
    if (first) document.getElementById(idOf(first.key))?.focus();
  };
  useEffect(() => {
    if (problems.length > 0) focusFirst(problems);
  }, [problems]);
  const prefix = pathOf('');
  const drawn = fields.filter((f) => !NO_PROBLEM_SHOWN.has(f.type) && shows(f, fields, value));
  const unshown = [...new Set(problems.filter((p) => p.path.startsWith(prefix) && !drawn.some((f) => at(f.key)(p))).map((p) => p.message))];

  const body = (
    <div className="flex flex-col gap-5" data-testid="questions">
      {unshown.length > 0 ? <Notice tone="danger" title={t('shared.questions.notSent')} description={unshown.join(' ')} data-testid="questions-unshown" /> : null}
      {fields.map((field) =>
        shows(field, fields, value) ? (
          <Question key={field.key} field={field} answer={own(value, field.key)} required={isRequired(field, value)} messages={messagesOf(field.key)} id={idOf(field.key)} disabled={disabled} optionLabel={optionLabel} lettered={lettered} onAnswer={(next) => set(field.key, next)} />
        ) : null,
      )}
    </div>
  );
  if (!submit) return <div className={className}>{body}</div>;
  return (
    <form
      className={cn('flex flex-col gap-6', className)}
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        if (submit.busy === true || disabled) return;
        const missing = checkAnswers(fields, value, t, pathOf);
        setFound(missing);
        if (missing.length > 0) {
          focusFirst(missing);
          return;
        }
        submit.onSubmit(answersToSend(fields, value));
      }}
    >
      {body}
      <Button type="submit" variant="primary" size="lg" className="w-full" disabled={submit.busy === true || disabled} data-testid="questions-send">
        {submit.label ?? t('shared.questions.send')}
      </Button>
    </form>
  );
}

interface QuestionProps {
  field: FormField;
  answer: unknown;
  required: boolean;
  messages: readonly string[];
  id: string;
  disabled: boolean;
  optionLabel: (field: FormField, option: string) => string;
  lettered: boolean;
  onAnswer: (next: unknown) => void;
}

function Question({ field, answer, required, messages, id, disabled, optionLabel, lettered, onAnswer }: QuestionProps) {
  const { t, country } = useApp();
  const invalid = messages.length > 0;
  const errorId = `${id}-problem`;
  const helpText = field.description?.trim() ?? '';
  const helpId = `${id}-help`;
  const describedBy = [helpText === '' ? '' : helpId, invalid ? errorId : ''].filter(Boolean).join(' ');
  const aria = { 'aria-invalid': invalid || undefined, 'aria-describedby': describedBy === '' ? undefined : describedBy };
  const help =
    helpText === '' ? null : (
      <p id={helpId} className="text-caption text-text-muted">
        {helpText}
      </p>
    );
  const star = required ? (
    <>
      <span aria-hidden className="text-text-accent">
        {' *'}
      </span>
      <span className="sr-only">{t('shared.questions.requiredHint')}</span>
    </>
  ) : null;
  const problem = invalid ? (
    <p id={errorId} role="alert" className="text-small text-danger">
      {messages.join(' ')}
    </p>
  ) : null;
  const text = typeof answer === 'string' ? answer : typeof answer === 'number' ? String(answer) : '';
  const words = (next: string) => onAnswer(next === '' ? undefined : next);
  const box = 'h-control-lg rounded-lg';

  switch (field.type) {
    case 'hidden':
    case 'file':
    case 'payment':
    case 'calculated':
      return null;
    case 'content':
      return field.text?.trim() ? (
        <p className="whitespace-pre-line text-body text-text" data-testid={`question-${field.key}`}>
          {field.text}
        </p>
      ) : null;
    case 'choice': {
      const options = field.options ?? [];
      if (options.length > MOST_TILES)
        return (
          <Frame field={field} label={field.label} star={star} htmlFor={id} help={help} problem={problem}>
            <Select value={typeof answer === 'string' ? answer : ''} onValueChange={(next) => words(next)} disabled={disabled}>
              <SelectTrigger id={id} className={box} {...aria}>
                <SelectValue placeholder={t('shared.questions.pick')} />
              </SelectTrigger>
              <SelectContent>
                {options.map((o) => (
                  <SelectItem key={o} value={o}>
                    {optionLabel(field, o)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Frame>
        );
      return (
        <Tiles field={field} id={id} star={star} help={help} problem={problem} invalid={invalid} aria={aria} disabled={disabled} picked={typeof answer === 'string' ? [answer] : []} several={false} optionLabel={optionLabel} lettered={lettered} onPick={(next) => onAnswer(next[0])} />
      );
    }
    case 'checkbox':
    case 'consent': {
      if (field.type === 'checkbox' && field.options !== undefined && field.options.length > 0) {
        const picked = Array.isArray(answer) ? answer.filter((x): x is string => typeof x === 'string') : [];
        return <Tiles field={field} id={id} star={star} help={help} problem={problem} invalid={invalid} aria={aria} disabled={disabled} picked={picked} several optionLabel={optionLabel} lettered={lettered} onPick={(next) => onAnswer(next.length > 0 ? next : undefined)} />;
      }
      const wording = field.type === 'consent' ? field.consent?.wording.trim() : undefined;
      return (
        <div className="flex flex-col gap-1.5" data-testid={`question-${field.key}`}>
          <div className="flex items-start gap-3">
            <Checkbox id={id} aria-labelledby={`${id}-label`} className="mt-0.5" checked={answer === true} disabled={disabled} onCheckedChange={(on) => onAnswer(on === true ? true : undefined)} {...aria} {...(wording ? { 'aria-describedby': [`${id}-wording`, invalid ? errorId : ''].join(' ').trim() } : {})} />
            <Label id={`${id}-label`} htmlFor={id} className="text-body text-text">
              {field.label}
              {star}
            </Label>
          </div>
          {wording ? (
            <p id={`${id}-wording`} className="ps-7 text-small text-text-muted">
              {wording}
            </p>
          ) : null}
          {problem}
        </div>
      );
    }
    case 'address': {
      const parts = answer !== null && typeof answer === 'object' && !Array.isArray(answer) ? (answer as Record<string, unknown>) : {};
      const partOf = (part: AddressPart) => {
        const v = own(parts, part);
        return part === 'lines' ? (Array.isArray(v) && typeof v[0] === 'string' ? v[0] : '') : typeof v === 'string' ? v : '';
      };
      const setPart = (part: AddressPart, next: string) => {
        const copy: Record<string, unknown> = { ...parts };
        if (next === '') delete copy[part];
        else copy[part] = part === 'lines' ? [next] : next;
        onAnswer(Object.keys(copy).length > 0 ? copy : undefined);
      };
      return (
        <fieldset className="flex min-w-0 flex-col gap-2" data-testid={`question-${field.key}`} aria-describedby={aria['aria-describedby']}>
          <legend className="pb-2 text-body-strong text-text">
            {field.label}
            {star}
          </legend>
          <div className="grid grid-cols-2 gap-2">
            {ADDRESS_PARTS.filter(({ part }) => part !== 'region' || country === 'US').map(({ part, autocomplete }) => (
              <Input
                key={part}
                id={part === 'lines' ? id : `${id}-${part}`}
                className={cn(box, part === 'lines' && 'col-span-2')}
                aria-label={t(`shared.questions.address.${part}`)}
                placeholder={t(`shared.questions.address.${part}`)}
                autoComplete={autocomplete}
                value={partOf(part)}
                disabled={disabled}
                aria-invalid={invalid || undefined}
                onChange={(e) => setPart(part, e.target.value)}
              />
            ))}
          </div>
          {problem}
        </fieldset>
      );
    }
    default: {
      if (field.type === 'text' && field.multiline === true)
        return (
          <Frame field={field} label={field.label} star={star} htmlFor={id} help={help} problem={problem}>
            <Textarea id={id} rows={4} className="min-h-28 rounded-lg" value={text} disabled={disabled} onChange={(e) => words(e.target.value)} {...aria} />
          </Frame>
        );
      const type = field.type === 'email' ? 'email' : field.type === 'phone' ? 'tel' : field.type === 'date' ? 'date' : field.type === 'number' ? 'number' : 'text';
      const autoComplete = field.type === 'email' ? 'email' : field.type === 'phone' ? 'tel' : field.mapTo === 'contact.name' ? 'name' : field.mapTo === 'contact.firstName' ? 'given-name' : field.mapTo === 'contact.lastName' ? 'family-name' : undefined;
      return (
        <Frame field={field} label={field.label} star={star} htmlFor={id} help={help} problem={problem}>
          <Input
            id={id}
            type={type}
            className={box}
            value={text}
            disabled={disabled}
            {...(autoComplete ? { autoComplete } : {})}
            {...(type === 'number' ? { inputMode: 'decimal' as const } : {})}
            onChange={(e) => {
              if (type !== 'number') return words(e.target.value);
              const n = e.target.valueAsNumber;
              onAnswer(Number.isFinite(n) ? n : undefined);
            }}
            {...aria}
          />
        </Frame>
      );
    }
  }
}

function Frame({ field, label, star, htmlFor, help, problem, children }: { field: FormField; label: string; star: ReactNode; htmlFor: string; help: ReactNode; problem: ReactNode; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-2" data-testid={`question-${field.key}`}>
      <Label htmlFor={htmlFor} className="text-body-strong text-text">
        {label}
        {star}
      </Label>
      {help}
      {children}
      {problem}
    </div>
  );
}

function Tiles({
  field,
  id,
  star,
  help,
  problem,
  invalid,
  aria,
  disabled,
  picked,
  several,
  optionLabel,
  lettered,
  onPick,
}: {
  field: FormField;
  id: string;
  star: ReactNode;
  help: ReactNode;
  problem: ReactNode;
  invalid: boolean;
  aria: { 'aria-describedby': string | undefined };
  disabled: boolean;
  picked: readonly string[];
  several: boolean;
  optionLabel: (field: FormField, option: string) => string;
  lettered: boolean;
  onPick: (next: string[]) => void;
}) {
  const options = field.options ?? [];
  return (
    <fieldset className="flex min-w-0 flex-col gap-2" data-testid={`question-${field.key}`} aria-describedby={aria['aria-describedby']}>
      <legend className="pb-2 text-body-strong text-text">
        {field.label}
        {star}
      </legend>
      {help}
      <div className="grid gap-2">
        {options.map((option, i) => {
          const on = picked.includes(option);
          return (
            <label
              key={option}
              className={cn(
                'flex min-h-control-lg cursor-pointer items-center gap-3 rounded-lg border bg-surface px-3 py-2 transition-colors has-focus-visible:shadow-focus',
                on ? 'border-accent bg-accent-soft' : invalid ? 'border-danger' : 'border-border-strong hover:border-accent-border',
                disabled && 'cursor-not-allowed opacity-50',
              )}
            >
              <input
                type={several ? 'checkbox' : 'radio'}
                className="sr-only"
                name={id}
                id={i === 0 ? id : `${id}-${i}`}
                value={option}
                checked={on}
                disabled={disabled}
                aria-invalid={invalid || undefined}
                onChange={(e) => onPick(several ? (e.target.checked ? [...picked, option] : picked.filter((p) => p !== option)) : [option])}
              />
              {lettered ? (
                <span aria-hidden className={cn('inline-grid size-6 shrink-0 place-items-center rounded-mark border text-caption-medium', on ? 'border-accent bg-accent text-accent-text' : 'border-border-strong bg-surface text-text-muted')}>
                  {LETTERS[i] ?? ''}
                </span>
              ) : (
                <span aria-hidden className={cn('inline-grid size-4 shrink-0 place-items-center border', several ? 'rounded-mark' : 'rounded-full', on ? 'border-accent bg-accent' : 'border-border-strong bg-surface')}>
                  {on ? <span className={cn('size-1.5 bg-accent-text', several ? 'rounded-mark' : 'rounded-full')} /> : null}
                </span>
              )}
              <span className="min-w-0 flex-1 text-body-medium text-text">{optionLabel(field, option)}</span>
            </label>
          );
        })}
      </div>
      {problem}
    </fieldset>
  );
}
