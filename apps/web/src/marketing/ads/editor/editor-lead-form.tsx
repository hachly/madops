// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FieldType, FormField } from '@mados/shared/form-fields';
import { Badge, Button, Combobox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea, cn } from '@mados/ui';
import { ChevronDown, ChevronLeft, ChevronRight, FileText, Pencil, Plus, X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import { useCustomerWords } from '../../../i18n/customer-words.ts';
import type { MessageKey, Translate } from '../../../i18n/translator.ts';
import { useAct } from '../../../money/common.tsx';
import { mayShow, useMay } from '../../../shared/may.tsx';
import { QuestionsEditor } from '../../../shared/questions/questions-editor.tsx';
import { CONTACT_FIELDS, normLeadForm, PREFILLED_QUESTIONS, type LeadFormInput, type ThankYouAction } from './editor-model.ts';
import { ChoiceCard, Field, FixedLine } from './editor-parts.tsx';

const PREFILLED: readonly string[] = PREFILLED_QUESTIONS;
const ACTIONS: readonly ThankYouAction[] = ['view-website', 'call-business', 'download'];
const LEAD_TYPES: readonly FieldType[] = ['text', 'email', 'phone'];
const MAX_QUESTIONS = 20;
const MAX_QUESTION_LENGTH = 200;
const MAPPING_TOOLS: readonly string[] = ['ad-leads.mapping.update'];

const typeOfUsual = (q: string): FieldType => (q === 'email' ? 'email' : q === 'phone_number' ? 'phone' : 'text');

function ownKey(fields: readonly FormField[]): string {
  let n = fields.length + 1;
  while (fields.some((f) => f.key === `own-${n}`)) n += 1;
  return `own-${n}`;
}

function fieldsOf(questions: readonly string[], words: (question: string) => string): FormField[] {
  const out: FormField[] = [];
  for (const q of questions) out.push(PREFILLED.includes(q) ? { key: q, label: words(q), type: typeOfUsual(q) } : { key: ownKey(out), label: q, type: 'text' });
  return out;
}

function questionOf(field: FormField, words: (question: string) => string): string {
  const label = field.label.trim();
  return PREFILLED.includes(field.key) && label === words(field.key) ? field.key : label;
}

interface FormDraft {
  name: string;
  formType: 'more-volume' | 'higher-intent';
  greetingHeadline: string;
  greetingDescription: string;
  questions: FormField[];
  privacyUrl: string;
  privacyText: string;
  consent: string;
  thanksHeadline: string;
  thanksDescription: string;
  thanksAction: ThankYouAction;
  thanksButton: string;
  thanksLink: string;
}

function draftOf(form: LeadFormInput | null, fallbackName: string, words: { greeting: string; greetingText: string; thanks: string; thanksText: string; button: string; question: (q: string) => string }): FormDraft {
  const f = normLeadForm(form);
  return {
    name: f?.name || fallbackName,
    formType: f?.formType ?? 'more-volume',
    greetingHeadline: f?.greeting?.headline ?? words.greeting,
    greetingDescription: f?.greeting?.description ?? words.greetingText,
    questions: fieldsOf(f?.questions.length ? f.questions : ['full_name', 'email', 'phone_number'], words.question),
    privacyUrl: f?.privacyPolicy?.url ?? '',
    privacyText: f?.privacyPolicy?.linkText ?? '',
    consent: f?.consentWording ?? '',
    thanksHeadline: f?.thankYou?.headline ?? words.thanks,
    thanksDescription: f?.thankYou?.description ?? words.thanksText,
    thanksAction: f?.thankYou?.callToAction ?? 'view-website',
    thanksButton: f?.thankYou?.buttonText ?? words.button,
    thanksLink: f?.thankYou?.link ?? '',
  };
}

function inputOf(d: FormDraft, words: (question: string) => string): LeadFormInput {
  return {
    name: d.name.trim(),
    questions: d.questions.map((f) => questionOf(f, words)),
    consentWording: d.consent.trim() === '' ? null : d.consent,
    formType: d.formType,
    greeting: d.greetingHeadline.trim() === '' ? null : { headline: d.greetingHeadline.trim(), description: d.greetingDescription },
    privacyPolicy: d.privacyUrl.trim() === '' ? null : { url: d.privacyUrl.trim(), linkText: d.privacyText.trim() === '' ? null : d.privacyText.trim() },
    thankYou:
      d.thanksHeadline.trim() === ''
        ? null
        : { headline: d.thanksHeadline.trim(), description: d.thanksDescription, callToAction: d.thanksAction, buttonText: d.thanksButton.trim(), link: d.thanksLink.trim() === '' ? null : d.thanksLink.trim() },
  };
}

export function useQuestionWords(): (question: string) => string {
  const { t } = useApp();
  return (q) => {
    if (/^message_[0-9]+$/.test(q)) return t('ads.editor.question.message');
    if (/^recording_[0-9]+$/.test(q)) return t('ads.editor.question.recording');
    return [...PREFILLED, 'lead_type', 'service_id', 'category_id'].includes(q) ? t(`ads.editor.question.${q}` as MessageKey) : q;
  };
}

export interface LeadFormFieldProps {
  adAccountId: string;
  pageRef: string | null;
  leadForm: LeadFormInput | null;
  leadFormRef: string | null;
  onChange: (next: { leadForm: LeadFormInput | null; leadFormRef: string | null }) => void;
  fixed: boolean;
  adName: string;
  pageName: string;
  picture: string | null;
  error: string | null;
}

export function LeadFormField({ adAccountId, pageRef, leadForm, leadFormRef, onChange, fixed, adName, pageName, picture, error }: LeadFormFieldProps) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const questionWords = useQuestionWords();
  const [building, setBuilding] = useState(false);
  const forms = useToolQuery('ad-leads.forms.list', { adAccountId, ...(pageRef ? { pageRef } : {}) });
  const list = forms.data?.forms ?? [];
  const chosen = list.find((f) => f.ref === leadFormRef);
  const built = normLeadForm(leadForm);
  return (
    <Field label={t('ads.editor.leadForm')} error={error} testId="ads-editor-lead-form">
      {built ? (
        <div className="flex max-w-160 items-center gap-3 rounded-md border border-border bg-surface-subtle p-3" data-testid="ads-editor-lead-form-built">
          <Icon icon={FileText} size="md" className="text-text-muted" />
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="truncate text-body-medium text-text">{built.name}</span>
            <span className="truncate text-small text-text-muted">
              {t(built.formType === 'higher-intent' ? 'ads.editor.formType.higher' : 'ads.editor.formType.volume')} · {built.questions.map(questionWords).join(', ')}
            </span>
          </span>
          {fixed ? null : (
            <>
              <Button size="sm" onClick={() => setBuilding(true)} data-testid="ads-editor-lead-form-edit">
                <Icon icon={Pencil} size="sm" />
                {t('ads.editor.edit')}
              </Button>
              <Button size="icon-sm" variant="ghost" aria-label={t('ads.editor.removeForm')} onClick={() => onChange({ leadForm: null, leadFormRef: null })} data-testid="ads-editor-lead-form-remove">
                <Icon icon={X} size="sm" />
              </Button>
            </>
          )}
        </div>
      ) : (
        <div className="flex max-w-160 flex-col gap-2 sm:flex-row sm:items-center">
          <div className="min-w-0 flex-1" data-testid="ads-editor-lead-form-pick">
            <Combobox
              className="w-full"
              options={list.map((f) => ({ id: f.ref, label: f.name, hint: f.status }))}
              value={leadFormRef}
              {...(leadFormRef && !chosen ? { valueLabel: leadFormRef } : {})}
              onValueChange={(ref) => onChange({ leadForm: null, leadFormRef: ref })}
              disabled={fixed}
              loading={forms.loading}
              text={{ label: t('ads.editor.leadForm'), placeholder: t('ads.editor.pickForm'), search: t('ads.editor.searchForms'), empty: t('ads.editor.noForms'), loading: t('ads.editor.searching') }}
            />
          </div>
          {fixed ? null : (
            <Button onClick={() => setBuilding(true)} data-testid="ads-editor-lead-form-build">
              <Icon icon={Plus} size="sm" />
              {t('ads.editor.buildForm')}
            </Button>
          )}
        </div>
      )}
      {fixed ? <FixedLine /> : null}
      {building ? (
        <LeadFormBuilder
          forCustomers={forCustomers}
          initial={leadForm}
          fallbackName={adName}
          pageName={pageName}
          picture={picture}
          onClose={() => setBuilding(false)}
          onKeep={(form) => {
            onChange({ leadForm: form, leadFormRef: null });
            setBuilding(false);
          }}
        />
      ) : null}
    </Field>
  );
}

type Part = 'type' | 'greeting' | 'questions' | 'privacy' | 'thanks';
type Step = 'greeting' | 'questions' | 'privacy' | 'review' | 'thanks';

function Fold({ part, open, onOpen, title, children }: { part: Part; open: boolean; onOpen: (part: Part) => void; title: string; children: ReactNode }) {
  return (
    <section className="rounded-md border border-border" data-testid={`ads-editor-form-part-${part}`}>
      <button type="button" className="flex h-control-lg w-full items-center gap-2 px-3 text-start text-body-medium text-text" aria-expanded={open} onClick={() => onOpen(part)} data-testid={`ads-editor-form-part-${part}-toggle`}>
        <Icon icon={ChevronDown} size="sm" className={cn('text-text-muted transition-transform', !open && '-rotate-90 rtl:rotate-90')} />
        {title}
      </button>
      {open ? <div className="flex flex-col gap-4 border-t border-border p-3">{children}</div> : null}
    </section>
  );
}

export function Counter({ n, max }: { n: number; max: number }) {
  const { t, format } = useApp();
  return <span className={cn('text-small tabular-nums', n > max ? 'text-danger' : 'text-text-muted')}>{t('ads.editor.count', { n: format.number(n), max: format.number(max) })}</span>;
}

function LeadFormBuilder({ forCustomers, initial, fallbackName, pageName, picture, onClose, onKeep }: { forCustomers: Translate; initial: LeadFormInput | null; fallbackName: string; pageName: string; picture: string | null; onClose: () => void; onKeep: (form: LeadFormInput) => void }) {
  const { t } = useApp();
  const questionWords = useQuestionWords();
  const [d, setD] = useState<FormDraft>(() =>
    draftOf(initial, fallbackName, {
      greeting: forCustomers('ads.editor.form.greetingDefault'),
      greetingText: forCustomers('ads.editor.form.greetingTextDefault'),
      thanks: forCustomers('ads.editor.form.thanksDefault'),
      thanksText: forCustomers('ads.editor.form.thanksTextDefault'),
      button: forCustomers('ads.editor.form.buttonDefault'),
      question: questionWords,
    }),
  );
  const [part, setPart] = useState<Part>('type');
  const [step, setStep] = useState<Step>('greeting');
  const change = (c: Partial<FormDraft>) => setD((now) => ({ ...now, ...c }));
  const steps: Step[] = ['greeting', 'questions', 'privacy', ...(d.formType === 'higher-intent' ? (['review'] as const) : []), 'thanks'];
  const openPart = (p: Part) => {
    setPart(p);
    const follow: Record<Part, Step> = { type: 'greeting', greeting: 'greeting', questions: 'questions', privacy: 'privacy', thanks: 'thanks' };
    setStep(follow[p]);
  };
  const questionProblems = d.questions.flatMap((f, i) => {
    const q = questionOf(f, questionWords);
    if (q === '') return [{ path: `fields.${i}.label`, message: t('ads.editor.form.questionEmpty') }];
    if (q.length > MAX_QUESTION_LENGTH) return [{ path: `fields.${i}.label`, message: t('ads.editor.form.questionLong', { max: MAX_QUESTION_LENGTH }) }];
    if (PREFILLED.includes(q) && f.key !== q) return [{ path: `fields.${i}.label`, message: t('ads.editor.form.questionIsUsual', { name: questionWords(q) }) }];
    return [];
  });
  const asked = new Set(d.questions.map((f) => f.key));
  const adds = [
    ...PREFILLED.map((q) => ({ id: q, label: questionWords(q), field: { key: q, label: questionWords(q), type: typeOfUsual(q) }, disabled: asked.has(q) })),
    { id: 'own', label: t('ads.editor.form.ownQuestion'), field: { key: ownKey(d.questions), label: '', type: 'text' as const }, apart: true },
  ];
  const ready = d.name.trim() !== '' && d.questions.length > 0 && d.questions.length <= MAX_QUESTIONS && questionProblems.length === 0 && d.greetingHeadline.length <= 60 && d.thanksHeadline.length <= 60 && d.thanksButton.length <= 60 && d.privacyText.length <= 70 && (d.thanksHeadline.trim() === '' || d.thanksButton.trim() !== '');
  const at = steps.indexOf(step);

  return (
    <Dialog open onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('ads.editor.form.title')} closeLabel={t('shell.close')} className="sm:max-w-5xl" data-testid="ads-editor-form-builder">
        <div className="flex flex-col gap-4 lg:flex-row">
          <div className="flex min-w-0 flex-1 flex-col gap-3">
            <Field id="ads-editor-form-name" label={t('ads.editor.form.name')} required>
              <Input id="ads-editor-form-name" value={d.name} onChange={(e) => change({ name: e.target.value })} data-testid="ads-editor-form-name" />
            </Field>
            <Fold part="type" open={part === 'type'} onOpen={openPart} title={t('ads.editor.form.type')}>
              <div role="radiogroup" aria-label={t('ads.editor.form.type')} className="flex flex-col gap-3 sm:flex-row">
                <ChoiceCard selected={d.formType === 'more-volume'} title={t('ads.editor.formType.volume')} description={t('ads.editor.formType.volumeHint')} onSelect={() => change({ formType: 'more-volume' })} testId="ads-editor-form-volume" />
                <ChoiceCard selected={d.formType === 'higher-intent'} title={t('ads.editor.formType.higher')} description={t('ads.editor.formType.higherHint')} onSelect={() => change({ formType: 'higher-intent' })} testId="ads-editor-form-higher" />
              </div>
            </Fold>
            <Fold part="greeting" open={part === 'greeting'} onOpen={openPart} title={t('ads.editor.form.greeting')}>
              <Field id="ads-editor-form-greeting" label={<span className="flex justify-between gap-2">{t('ads.editor.form.headline')}<Counter n={d.greetingHeadline.length} max={60} /></span>}>
                <Input id="ads-editor-form-greeting" data-testid="ads-editor-form-greeting" value={d.greetingHeadline} onChange={(e) => change({ greetingHeadline: e.target.value })} aria-invalid={d.greetingHeadline.length > 60 || undefined} />
              </Field>
              <Field id="ads-editor-form-greeting-text" label={t('ads.editor.form.description')}>
                <Textarea id="ads-editor-form-greeting-text" data-testid="ads-editor-form-greeting-text" rows={3} maxLength={2000} value={d.greetingDescription} onChange={(e) => change({ greetingDescription: e.target.value })} />
              </Field>
            </Fold>
            <Fold part="questions" open={part === 'questions'} onOpen={openPart} title={t('ads.editor.form.questions')}>
              <QuestionsEditor
                value={d.questions}
                onChange={(questions) => change({ questions })}
                types={LEAD_TYPES}
                features={[]}
                plain
                problems={questionProblems}
                max={MAX_QUESTIONS}
                adds={adds}
                extras={(field, index, patch) => {
                  const usual = PREFILLED.includes(field.key);
                  const kept = usual && questionOf(field, questionWords) === field.key;
                  return (
                    <FieldRow label={t('ads.editor.form.answer')}>
                      <span className="flex min-h-control flex-wrap items-center gap-2 text-small text-text-muted" data-testid={`ads-editor-form-question-answer-${index}`}>
                        {t(kept ? 'ads.editor.form.answerPrefilled' : usual ? 'ads.editor.form.answerEdited' : 'ads.editor.form.answerOwn')}
                        {usual && !kept ? (
                          <Button size="sm" variant="ghost" onClick={() => patch({ label: questionWords(field.key) })} data-testid={`ads-editor-form-question-usual-${index}`}>
                            {t('ads.editor.form.usualWords')}
                          </Button>
                        ) : null}
                      </span>
                    </FieldRow>
                  );
                }}
                words={{ add: t('ads.editor.form.addQuestion'), empty: t('ads.editor.form.noQuestions'), untitled: (index) => t('ads.editor.form.customNumber', { n: index + 1 }) }}
                lead={<span className="text-small text-text-muted">{t('ads.editor.form.questionsHint', { max: MAX_QUESTIONS })}</span>}
                testIds={{
                  list: 'ads-editor-form-questions',
                  add: 'ads-editor-form-add-question',
                  addChoice: (id) => `ads-editor-form-q-${id}`,
                  row: (index) => `ads-editor-form-question-${index}`,
                  label: (index) => `ads-editor-form-question-label-${index}`,
                  remove: (index) => `ads-editor-form-question-remove-${index}`,
                }}
                idPrefix="ads-editor-form-question"
              />
            </Fold>
            <Fold part="privacy" open={part === 'privacy'} onOpen={openPart} title={t('ads.editor.form.privacy')}>
              <div className="grid gap-3 sm:grid-cols-2">
                <Field id="ads-editor-form-privacy-url" label={t('ads.editor.form.privacyUrl')} help={t('ads.editor.form.privacyUrlHint')}>
                  <Input id="ads-editor-form-privacy-url" type="url" value={d.privacyUrl} onChange={(e) => change({ privacyUrl: e.target.value })} data-testid="ads-editor-form-privacy-url" />
                </Field>
                <Field id="ads-editor-form-privacy-text" label={<span className="flex justify-between gap-2">{t('ads.editor.form.privacyText')}<Counter n={d.privacyText.length} max={70} /></span>}>
                  <Input id="ads-editor-form-privacy-text" data-testid="ads-editor-form-privacy-text" value={d.privacyText} onChange={(e) => change({ privacyText: e.target.value })} />
                </Field>
              </div>
              <Field id="ads-editor-form-consent" label={t('ads.editor.form.consent')} help={t('ads.editor.form.consentHint')}>
                <Textarea id="ads-editor-form-consent" data-testid="ads-editor-form-consent" rows={2} maxLength={2000} value={d.consent} onChange={(e) => change({ consent: e.target.value })} />
              </Field>
            </Fold>
            <Fold part="thanks" open={part === 'thanks'} onOpen={openPart} title={t('ads.editor.form.thanks')}>
              <Field id="ads-editor-form-thanks" label={<span className="flex justify-between gap-2">{t('ads.editor.form.headline')}<Counter n={d.thanksHeadline.length} max={60} /></span>}>
                <Input id="ads-editor-form-thanks" data-testid="ads-editor-form-thanks" value={d.thanksHeadline} onChange={(e) => change({ thanksHeadline: e.target.value })} />
              </Field>
              <Field id="ads-editor-form-thanks-text" label={t('ads.editor.form.description')}>
                <Textarea id="ads-editor-form-thanks-text" data-testid="ads-editor-form-thanks-text" rows={2} maxLength={2000} value={d.thanksDescription} onChange={(e) => change({ thanksDescription: e.target.value })} />
              </Field>
              <Field label={t('ads.editor.form.button')}>
                <div role="radiogroup" aria-label={t('ads.editor.form.button')} className="flex flex-wrap gap-x-5 gap-y-2">
                  {ACTIONS.map((a) => (
                    <label key={a} className="flex items-center gap-2 text-body text-text">
                      <input type="radio" name="ads-editor-form-action" className="size-checkbox accent-accent" checked={d.thanksAction === a} onChange={() => change({ thanksAction: a })} data-testid={`ads-editor-form-action-${a}`} />
                      {t(`ads.editor.form.action.${a}` as MessageKey)}
                    </label>
                  ))}
                </div>
              </Field>
              <div className="grid gap-3 sm:grid-cols-2">
                <Field id="ads-editor-form-button" label={<span className="flex justify-between gap-2">{t('ads.editor.form.buttonText')}<Counter n={d.thanksButton.length} max={60} /></span>}>
                  <Input id="ads-editor-form-button" data-testid="ads-editor-form-button" value={d.thanksButton} onChange={(e) => change({ thanksButton: e.target.value })} />
                </Field>
                <Field id="ads-editor-form-link" label={t(d.thanksAction === 'call-business' ? 'ads.editor.form.phone' : 'ads.editor.form.link')}>
                  <Input id="ads-editor-form-link" data-testid="ads-editor-form-link" type={d.thanksAction === 'call-business' ? 'tel' : 'url'} value={d.thanksLink} onChange={(e) => change({ thanksLink: e.target.value })} />
                </Field>
              </div>
            </Fold>
          </div>
          <div className="flex w-full shrink-0 flex-col gap-2 lg:w-80">
            <div className="flex items-center justify-between gap-2">
              <span className="text-body-medium text-text">{t('ads.editor.form.preview')}</span>
              <span className="flex gap-1">
                <Button size="icon-sm" aria-label={t('ads.editor.form.previous')} disabled={at <= 0} onClick={() => setStep(steps[at - 1] ?? step)} data-testid="ads-editor-form-previous">
                  <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
                </Button>
                <Button size="icon-sm" aria-label={t('ads.editor.form.next')} disabled={at >= steps.length - 1} onClick={() => setStep(steps[at + 1] ?? step)} data-testid="ads-editor-form-next">
                  <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
                </Button>
              </span>
            </div>
            <Phone draft={d} step={steps.includes(step) ? step : 'greeting'} pageName={pageName} picture={picture} />
          </div>
        </div>
        <div className="flex justify-end gap-2 border-t border-border pt-4">
          <Button size="lg" variant="ghost" onClick={onClose} data-testid="ads-editor-form-cancel">
            {t('ads.editor.cancel')}
          </Button>
          <Button size="lg" variant="primary" disabled={!ready} onClick={() => onKeep(inputOf(d, questionWords))} data-testid="ads-editor-form-keep">
            {t('ads.editor.form.keep')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Phone({ draft: d, step, pageName, picture }: { draft: FormDraft; step: Step; pageName: string; picture: string | null }) {
  const { t } = useApp();
  const questions = d.questions.map((f) => f.label.trim()).filter((q) => q !== '');
  return (
    <div className="mx-auto flex aspect-9/16 w-full max-w-72 flex-col overflow-hidden rounded-xl border-4 border-border-strong bg-surface-subtle" data-testid="ads-editor-form-phone" data-step={step}>
      {picture ? <img src={picture} alt="" className="h-24 w-full shrink-0 object-cover" /> : <span className="h-24 w-full shrink-0 bg-chip" />}
      <div className="-mt-6 flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto rounded-t-lg bg-surface p-4">
        <span className="text-small-medium text-text-muted">{pageName}</span>
        {step === 'greeting' ? (
          <>
            <span className="text-heading text-text wrap-anywhere">{d.greetingHeadline || t('ads.editor.form.greeting')}</span>
            <p className="whitespace-pre-line text-small text-text-secondary wrap-anywhere">{d.greetingDescription}</p>
          </>
        ) : null}
        {step === 'questions' || step === 'review' ? (
          <>
            <span className="text-heading text-text">{t(step === 'review' ? 'ads.editor.form.reviewStep' : 'ads.editor.form.questionsStep')}</span>
            {questions.map((q, i) => (
              <span key={i} className="flex flex-col gap-1">
                <span className="text-caption text-text-muted">{q}</span>
                <span className="h-7 rounded-sm border border-border bg-surface-subtle" />
              </span>
            ))}
          </>
        ) : null}
        {step === 'privacy' ? (
          <>
            <span className="text-heading text-text">{t('ads.editor.form.privacy')}</span>
            <p className="text-small text-text-secondary">{t('ads.editor.form.privacyStep', { page: pageName })}</p>
            {d.privacyUrl ? <span className="text-small text-text-accent underline wrap-anywhere">{d.privacyText || d.privacyUrl}</span> : null}
            {d.consent ? (
              <span className="flex items-start gap-2 text-small text-text-secondary">
                <span className="mt-0.5 size-3 shrink-0 rounded-xs border border-border-control" />
                <span className="wrap-anywhere">{d.consent}</span>
              </span>
            ) : null}
          </>
        ) : null}
        {step === 'thanks' ? (
          <>
            <span className="text-heading text-text wrap-anywhere">{d.thanksHeadline || t('ads.editor.form.thanks')}</span>
            <p className="whitespace-pre-line text-small text-text-secondary wrap-anywhere">{d.thanksDescription}</p>
          </>
        ) : null}
        <span className="mt-auto inline-flex h-control items-center justify-center rounded-sm bg-accent px-3 text-control text-accent-text">
          {step === 'thanks' ? d.thanksButton || t('ads.editor.form.buttonDefault') : step === 'privacy' || step === 'review' ? t('ads.editor.form.submit') : t('ads.editor.form.continue')}
        </span>
      </div>
    </div>
  );
}

const HAS_USUAL: ReadonlySet<string> = new Set(['full_name', 'name', 'first_name', 'last_name', 'email', 'work_email', 'work_phone', 'phone_number', 'phone', 'city', 'company_name']);

export function LeadMapping({ source, questions: asked, labels = {} }: { source: { adId: string } | { adAccountId: string; formRef: string }; questions: readonly string[]; labels?: Readonly<Record<string, string>> }) {
  const { t, format } = useApp();
  const act = useAct();
  const usualWords = useQuestionWords();
  const questionWords = (q: string) => labels[q] ?? usualWords(q);
  const leads = useToolQuery('ad-leads.rejected.list', source);
  const fields = useToolQuery('custom-fields.list', { kind: 'contact' });
  const [mapping, setMapping] = useState<Record<string, string> | null>(null);
  const { may, probe } = useMay(MAPPING_TOOLS);
  const mayChange = may !== undefined && mayShow(may, 'ad-leads.mapping.update');
  const form = leads.data?.form;
  if (!leads.data || (!form && 'adId' in source)) return null;
  const saved = form?.mapping ?? {};
  const current = mapping ?? saved;
  const questions = [...new Set([...asked, ...Object.keys(saved)])];
  const USUAL = '__usual';
  const targets = [...CONTACT_FIELDS.map((f) => ({ id: f, label: t(`ads.editor.contactField.${f}` as MessageKey) })), ...(fields.data?.fields ?? []).map((f) => ({ id: f.key, label: f.name }))];
  return (
    <section className="flex flex-col gap-3 rounded-md border border-border p-3" data-testid="ads-editor-lead-mapping">
      {probe}
      <h3 className="text-heading text-text">{t('ads.editor.mapping')}</h3>
      {questions.length === 0 ? <p className="text-body text-text-muted">{t('ads.editor.noQuestions')}</p> : null}
      {questions.map((q) => (
        <div key={q} className="flex flex-wrap items-center gap-2">
          <Label className="w-48 truncate text-body text-text">{questionWords(q)}</Label>
          <Select value={current[q] || USUAL} disabled={!mayChange} onValueChange={(v) => setMapping({ ...current, [q]: v === USUAL ? '' : v })}>
            <SelectTrigger className="max-w-72 flex-1" aria-label={t('ads.editor.fieldFor', { question: questionWords(q) })} data-testid={`ads-editor-mapping-${q}`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={USUAL}>{t(HAS_USUAL.has(q.toLowerCase()) ? 'ads.editor.usualMeaning' : 'ads.editor.noField')}</SelectItem>
              {targets.map((f) => (
                <SelectItem key={f.id} value={f.id}>
                  {f.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      ))}
      {mayChange ? (
        <div className="flex justify-end">
          <Button
            disabled={mapping === null}
            onClick={() =>
              void act({
                tool: 'ad-leads.mapping.update',
                input: { ...source, mapping: Object.fromEntries(Object.entries(current).filter(([, v]) => v !== '')) },
                done: () => t('ads.editor.mappingSaved'),
                refresh: ['ad-leads.rejected.list', 'ad-leads.sources.list'],
              }).then((done) => (done ? setMapping(null) : undefined))
            }
            data-testid="ads-editor-mapping-save"
          >
            {t('ads.editor.saveMapping')}
          </Button>
        </div>
      ) : null}
      {leads.data && leads.data.rejected.length > 0 ? (
        <div className="flex flex-col gap-2">
          <h4 className="flex items-center gap-2 text-body-medium text-text">
            {t('ads.editor.rejectedAnswers')}
            <Badge>{format.number(leads.data.rejected.length)}</Badge>
          </h4>
          <div className="overflow-hidden rounded-md border border-border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('ads.editor.answered')}</TableHead>
                  <TableHead>{t('ads.editor.whyNotAdded')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {leads.data.rejected.map((r) => (
                  <TableRow key={r.id}>
                    <TableCell>
                      <Mono>{format.dateTime(new Date(r.answeredAt))}</Mono>
                    </TableCell>
                    <TableCell>{r.reason}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        </div>
      ) : null}
    </section>
  );
}
