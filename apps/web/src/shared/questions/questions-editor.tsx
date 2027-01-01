// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sameAnswer, type FieldType, type FormField } from '@mados/shared/form-fields';
import { Badge, Button, Card, Checkbox, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Plus, Trash2 } from 'lucide-react';
import { Fragment, useEffect, useRef, useState, type ReactNode } from 'react';
import { useOwnCurrency } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import { useCustomerWords } from '../../i18n/customer-words.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { MoneyInput } from '../money-input.tsx';
import { PurposeSelect } from '../purpose-select.tsx';
import { SoldItems } from './sold-items.tsx';

export type FieldPatch = { [K in keyof FormField]?: FormField[K] | undefined };

export type QuestionFeature = 'key' | 'required' | 'mapTo' | 'prefill' | 'conditions' | 'slide' | 'checkboxOptions' | 'terms' | 'adTracking';

export interface QuestionsEditorProps {
  value: readonly FormField[];
  onChange: (fields: FormField[]) => void;
  types: readonly FieldType[];
  features: readonly QuestionFeature[];
  problems?: readonly { path: string; message: string }[];
  max?: number;
  min?: number;
  mapChoices?: readonly { value: string; label: string; file?: boolean; only?: FieldType }[];
  extras?: (field: FormField, index: number, patch: (next: FieldPatch) => void) => ReactNode;
  newField?: (type: FieldType, fields: readonly FormField[]) => FormField;
  addOne?: FieldType;
  adds?: readonly { id: string; label: string; field: FormField; disabled?: boolean; apart?: boolean }[];
  plain?: boolean;
  labelLines?: number;
  words: {
    add: string;
    empty?: string;
    type?: (type: FieldType) => string;
    untitled?: (index: number) => string;
  };
  lead?: ReactNode;
  notices?: ReactNode;
  testIds?: {
    list?: string;
    add?: string;
    addType?: (type: FieldType) => string;
    addChoice?: (id: string) => string;
    row?: (index: number) => string;
    label?: (index: number) => string;
    remove?: (index: number) => string;
  };
  idPrefix?: string;
}

const NONE = 'none';
const ALWAYS = 'always';

export function freshKey(type: FieldType, fields: readonly FormField[]): string {
  const taken = new Set(fields.map((f) => f.key));
  if (!taken.has(type)) return type;
  for (let n = 2; ; n++) if (!taken.has(`${type}-${n}`)) return `${type}-${n}`;
}

export function withChange(field: FormField, next: FieldPatch): FormField {
  const out: Record<string, unknown> = { ...field };
  for (const [key, value] of Object.entries(next)) {
    if (value === undefined) delete out[key];
    else out[key] = value;
  }
  return out as unknown as FormField;
}

export function QuestionsEditor(props: QuestionsEditorProps) {
  const { value: fields, onChange, types, problems = [], max, min = 0, extras, addOne, adds, words, lead, notices, testIds = {}, idPrefix = 'field' } = props;
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const typeName = (type: FieldType) => words.type?.(type) ?? t(`shared.questions.type.${type}` as MessageKey);
  const nameOf = (field: FormField, index: number) => (field.label.trim() === '' && words.untitled ? words.untitled(index) : field.label);
  const full = max !== undefined && fields.length >= max;
  const savesTo = (field: FormField) => (field.mapTo ? (props.mapChoices?.find((c) => c.value === field.mapTo)?.label ?? null) : null);

  const lastId = useRef(0);
  const [ids, setIds] = useState<number[]>(() => fields.map(() => ++lastId.current));
  let rowIds = ids;
  if (ids.length !== fields.length) {
    rowIds = fields.map((_, i) => ids[i] ?? ++lastId.current);
    setIds(rowIds);
  }
  const idAt = (index: number) => rowIds[index] ?? -1;
  const [openId, setOpenId] = useState<number | null>(null);

  const signature = JSON.stringify(problems);
  const [given, setGiven] = useState<{ signature: string; ids: number[]; refused?: number | undefined }>({ signature, ids: rowIds });
  const about = (at: number) => problems.filter((p) => p.path === `fields.${at}` || p.path.startsWith(`fields.${at}.`)).map((p) => p.message);
  let givenIds = given.ids;
  if (given.signature !== signature) {
    givenIds = rowIds;
    const wrong = given.signature === '[]' ? rowIds.filter((_, at) => about(at).length > 0) : [];
    const refused = wrong.find((id) => id === openId) ?? wrong[0];
    setGiven({ signature, ids: rowIds, refused });
    if (refused !== undefined) setOpenId(refused);
  }
  const problemAt = (index: number) => about(givenIds.indexOf(idAt(index)));
  const list = useRef<HTMLOListElement>(null);
  useEffect(() => {
    if (given.refused !== undefined) list.current?.children[given.ids.indexOf(given.refused)]?.querySelector('[aria-expanded]')?.scrollIntoView({ block: 'center' });
  }, [given]);

  const change = (index: number, next: FieldPatch) => onChange(fields.map((f, i) => (i === index ? withChange(f, next) : f)));
  const move = (index: number, by: -1 | 1) => {
    const to = index + by;
    if (to < 0 || to >= fields.length) return;
    const swap = <T,>(list: readonly T[]): T[] => {
      const copy = [...list];
      const [taken] = copy.splice(index, 1);
      if (taken !== undefined) copy.splice(to, 0, taken);
      return copy;
    };
    onChange(swap(fields));
    setIds(swap(rowIds));
    setOpenId(idAt(index));
  };
  const addField = (field: FormField) => {
    if (full) return;
    const id = ++lastId.current;
    onChange([...fields, field]);
    setIds([...rowIds, id]);
    setOpenId(id);
  };
  const add = (type: FieldType) => addField(props.newField ? props.newField(type, fields) : { key: freshKey(type, fields), label: words.type?.(type) ?? forCustomers(`shared.questions.type.${type}` as MessageKey), type, ...(type === 'choice' ? { options: [] } : {}) });
  const remove = (index: number) => {
    onChange(fields.filter((_, i) => i !== index));
    setIds(rowIds.filter((_, i) => i !== index));
  };

  const addButton = (
    <Button data-testid={testIds.add ?? 'add-field'} disabled={full} {...(addOne ? { onClick: () => add(addOne) } : {})}>
      <Icon icon={Plus} size="sm" />
      {words.add}
    </Button>
  );

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-end justify-between gap-2">
        {lead ?? <span />}
        {addOne ? (
          addButton
        ) : (
          <Menu>
            <MenuTrigger asChild>{addButton}</MenuTrigger>
            <MenuContent className="max-h-80 overflow-y-auto">
              {adds
                ? adds.map((entry) => (
                    <Fragment key={entry.id}>
                      {entry.apart ? <MenuSeparator /> : null}
                      <MenuItem disabled={entry.disabled === true} onSelect={() => addField(entry.field)} data-testid={testIds.addChoice ? testIds.addChoice(entry.id) : `add-field-${entry.id}`}>
                        {entry.label}
                      </MenuItem>
                    </Fragment>
                  ))
                : types.map((type) => (
                    <MenuItem key={type} onSelect={() => add(type)} data-testid={testIds.addType ? testIds.addType(type) : `add-field-${type}`}>
                      {typeName(type)}
                    </MenuItem>
                  ))}
            </MenuContent>
          </Menu>
        )}
      </div>
      {notices}
      {fields.length === 0 && words.empty ? <p className="rounded-md border border-dashed border-border-strong p-6 text-center text-body text-text-muted">{words.empty}</p> : null}
      <ol ref={list} className="flex flex-col gap-2" data-testid={testIds.list ?? 'field-list'}>
        {fields.map((field, index) => {
          const said = problemAt(index);
          const expanded = openId === idAt(index);
          const name = nameOf(field, index);
          return (
            <li key={idAt(index)} className="@container" data-testid={testIds.row ? testIds.row(index) : 'field-row'} data-field-key={field.key}>
              <Card className={said.length > 0 ? 'border-danger' : undefined}>
                <div className="flex flex-wrap items-center justify-end gap-2 px-3 py-2">
                  <button type="button" className="grid min-w-0 basis-full items-center justify-start gap-x-2 gap-y-1 text-start @xl:flex @xl:flex-1" aria-expanded={expanded} onClick={() => setOpenId(expanded ? null : idAt(index))} data-testid="field-toggle">
                    <Icon icon={expanded ? ChevronDown : ChevronRight} size="sm" className="col-start-1 row-start-1 shrink-0 text-text-muted rtl:-scale-x-100" />
                    <span className="col-start-2 row-start-1 min-w-0 truncate text-body-medium text-text @max-xl:wrap-anywhere @max-xl:whitespace-normal">{name}</span>
                    <span className="col-start-2 row-start-2 flex min-w-0 flex-wrap items-center gap-1 @xl:flex-nowrap">
                      <Badge>{typeName(field.type)}</Badge>
                      {field.required ? <Badge tone="accent">{t('shared.questions.requiredBadge')}</Badge> : null}
                      {savesTo(field) ? <span className="hidden min-w-0 truncate text-small text-text-muted sm:inline" data-testid="field-saves-to">{savesTo(field)}</span> : null}
                    </span>
                  </button>
                  <Button size="icon-sm" variant="ghost" disabled={index === 0} aria-label={t('shared.questions.moveUp', { name })} onClick={() => move(index, -1)}>
                    <Icon icon={ArrowUp} size="sm" />
                  </Button>
                  <Button size="icon-sm" variant="ghost" disabled={index === fields.length - 1} aria-label={t('shared.questions.moveDown', { name })} onClick={() => move(index, 1)}>
                    <Icon icon={ArrowDown} size="sm" />
                  </Button>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    disabled={fields.length <= min}
                    aria-label={t('shared.questions.remove', { name })}
                    onClick={() => remove(index)}
                    data-testid={testIds.remove ? testIds.remove(index) : 'field-remove'}
                  >
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </div>
                {said.length > 0 ? <p className="px-3 pb-2 text-caption text-danger">{said.join(' ')}</p> : null}
                {expanded ? (
                  <div className="flex flex-col gap-1 border-t border-border p-3" data-testid="field-settings">
                    <FieldSettings {...props} field={field} index={index} fields={fields} typeName={typeName} idPrefix={idPrefix} labelTestId={testIds.label?.(index) ?? 'field-label'} onPatch={(next) => change(index, next)} />
                    {extras?.(field, index, (next) => change(index, next))}
                  </div>
                ) : null}
              </Card>
            </li>
          );
        })}
      </ol>
    </div>
  );
}

function FieldSettings({
  field,
  index,
  fields,
  types,
  features,
  mapChoices = [],
  typeName,
  idPrefix,
  words,
  plain = false,
  labelLines = 1,
  labelTestId,
  onPatch,
}: QuestionsEditorProps & { field: FormField; index: number; fields: readonly FormField[]; typeName: (type: FieldType) => string; idPrefix: string; labelTestId: string; onPatch: (next: FieldPatch) => void }) {
  const { t } = useApp();
  const has = (feature: QuestionFeature) => features.includes(feature);
  const id = (part: string) => `${idPrefix}-${index}-${part}`;
  const [advanced, setAdvanced] = useState(field.type === 'hidden');
  const showsKey = has('key');
  const showsPrefill = has('prefill') && field.type !== 'hidden' && field.type !== 'file';
  const earlier = fields.slice(0, index).filter((f) => (f.type !== 'content' && f.type !== 'file') || f.key === field.showWhen?.field);
  const typed = (type: FieldType) => !plain && field.type === type;
  const takesOptions = typed('choice') || (typed('checkbox') && has('checkboxOptions'));
  return (
    <>
      <FieldRow label={t('shared.questions.label')} htmlFor={id('label')}>
        {labelLines > 1 ? (
          <Textarea id={id('label')} rows={labelLines} value={field.label} placeholder={words.untitled?.(index)} onChange={(e) => onPatch({ label: e.target.value })} data-testid={labelTestId} />
        ) : (
          <Input id={id('label')} value={field.label} placeholder={words.untitled?.(index)} onChange={(e) => onPatch({ label: e.target.value })} data-testid={labelTestId} />
        )}
      </FieldRow>
      {types.length > 1 && !plain ? (
        <FieldRow label={t('shared.questions.type')} htmlFor={id('type')}>
          <Select value={field.type} onValueChange={(value) => onPatch({ type: value as FieldType, ...((value === 'file') === (field.type === 'file') ? {} : { mapTo: null }) })}>
            <SelectTrigger id={id('type')} data-testid="field-type">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(types.includes(field.type) ? types : [field.type, ...types]).map((type) => (
                <SelectItem key={type} value={type}>
                  {typeName(type)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
      {typed('content') ? (
        <>
          <FieldRow label={t('shared.questions.text')} htmlFor={id('text')}>
            <Textarea id={id('text')} rows={3} value={field.text ?? ''} onChange={(e) => onPatch({ text: e.target.value || undefined })} data-testid="field-text" />
          </FieldRow>
          <FieldRow label={t('shared.questions.html')} htmlFor={id('html')}>
            <Textarea id={id('html')} rows={6} className="font-mono" value={field.html ?? ''} onChange={(e) => onPatch({ html: e.target.value || undefined })} data-testid="field-html" />
          </FieldRow>
        </>
      ) : null}
      {has('required') && field.type !== 'hidden' && field.type !== 'calculated' && field.type !== 'content' ? (
        <FieldRow label={t('shared.questions.required')} htmlFor={id('required')}>
          <div className="flex min-h-control items-center">
            <Switch id={id('required')} checked={field.required === true} onCheckedChange={(on) => onPatch({ required: on ? true : undefined })} data-testid="field-required" />
          </div>
        </FieldRow>
      ) : null}
      {has('mapTo') && field.type !== 'consent' && field.type !== 'payment' && field.type !== 'content' ? (
        <FieldRow label={t('shared.questions.mapTo')} htmlFor={id('map')}>
          <Select value={field.mapTo ?? NONE} onValueChange={(value) => onPatch({ mapTo: value === NONE ? null : value })}>
            <SelectTrigger id={id('map')} data-testid="field-map">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('shared.questions.submissionOnly')}</SelectItem>
              {mapChoices.filter((choice) => (choice.file === true) === (field.type === 'file') || choice.value === field.mapTo).filter((choice) => !choice.only || choice.only === field.type).map((choice) => (
                <SelectItem key={choice.value} value={choice.value}>
                  {choice.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
      {takesOptions ? (
        <FieldRow label={t('shared.questions.options')} htmlFor={id('options')}>
          <OptionsInput id={id('options')} options={field.options ?? []} onChange={(options) => onPatch({ options })} />
        </FieldRow>
      ) : null}
      {typed('calculated') ? (
        <FieldRow label={t('shared.questions.formula')} htmlFor={id('formula')}>
          <Input id={id('formula')} className="font-mono" value={field.formula ?? ''} onChange={(e) => onPatch({ formula: e.target.value || undefined })} placeholder={t('shared.questions.formulaHint')} />
        </FieldRow>
      ) : null}
      {typed('text') ? (
        <FieldRow label={t('shared.questions.multiline')} htmlFor={id('multiline')}>
          <div className="flex min-h-control items-center">
            <Switch id={id('multiline')} checked={field.multiline === true} onCheckedChange={(on) => onPatch({ multiline: on ? true : undefined })} data-testid="field-multiline" />
          </div>
        </FieldRow>
      ) : null}
      {typed('phone') ? (
        <FieldRow label={t('shared.questions.verify')} htmlFor={id('verify')}>
          <div className="flex min-h-control items-center">
            <Switch id={id('verify')} checked={field.verify === true} onCheckedChange={(on) => onPatch({ verify: on ? true : undefined })} />
          </div>
        </FieldRow>
      ) : null}
      {has('terms') && typed('checkbox') ? (
        <FieldRow label={t('shared.questions.terms')} htmlFor={id('terms')}>
          <div className="flex min-h-control items-center">
            <Switch id={id('terms')} checked={field.terms === true} onCheckedChange={(on) => onPatch({ terms: on ? true : undefined })} />
          </div>
        </FieldRow>
      ) : null}
      {typed('consent') ? <ConsentSettings field={field} adTracking={has('adTracking')} id={(part) => id(`consent-${part}`)} onPatch={onPatch} /> : null}
      {typed('payment') ? <PaymentSettings field={field} id={(part) => id(`payment-${part}`)} onPatch={onPatch} undelivered={has('mapTo') && !fields.some((f) => f.mapTo?.startsWith('delivery.'))} /> : null}
      {has('conditions') && earlier.length > 0 ? (
        <FieldRow label={t('shared.questions.showWhen')} htmlFor={id('show')}>
          <div className="flex flex-col gap-2">
            <Select value={field.showWhen?.field ?? ALWAYS} onValueChange={(value) => onPatch({ showWhen: value === ALWAYS ? undefined : { field: value, equals: takesYes(fields.find((f) => f.key === value)) ? true : [] } })}>
              <SelectTrigger id={id('show')} data-testid="field-show-when">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALWAYS}>{t('shared.questions.always')}</SelectItem>
                {earlier.map((f) => (
                  <SelectItem key={f.key} value={f.key}>
                    {f.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {field.showWhen ? <WantedAnswers asked={fields.find((f) => f.key === field.showWhen?.field)} wanted={field.showWhen.equals} onChange={(equals) => onPatch({ showWhen: { field: field.showWhen?.field ?? '', equals } })} /> : null}
          </div>
        </FieldRow>
      ) : null}
      {showsKey || showsPrefill ? (
        <div className="flex flex-col gap-1">
          <Button type="button" size="sm" variant="ghost" className="self-start" aria-expanded={advanced} onClick={() => setAdvanced(!advanced)} data-testid="field-advanced">
            <Icon icon={advanced ? ChevronDown : ChevronRight} size="sm" className="rtl:-scale-x-100" />
            {t('shared.questions.advanced')}
          </Button>
          {advanced && showsKey ? (
            <FieldRow label={t('shared.questions.key')} htmlFor={id('key')}>
              <div className="flex flex-col gap-1">
                <Input id={id('key')} className="font-mono" value={field.key} onChange={(e) => onPatch({ key: e.target.value })} aria-describedby={id('key-hint')} data-testid="field-key" />
                <span id={id('key-hint')} className="text-small text-text-muted">
                  {t(field.type === 'hidden' ? 'shared.questions.keyHintHidden' : 'shared.questions.keyHint')}
                </span>
              </div>
            </FieldRow>
          ) : null}
          {advanced && showsPrefill ? (
            <FieldRow label={t('shared.questions.prefill')} htmlFor={id('prefill')}>
              <div className="flex flex-col gap-1">
                <Input id={id('prefill')} value={field.prefillFrom ?? ''} onChange={(e) => onPatch({ prefillFrom: e.target.value || undefined })} placeholder={t('shared.questions.prefillPlaceholder')} aria-describedby={id('prefill-hint')} data-testid="field-prefill" />
                <span id={id('prefill-hint')} className="text-small text-text-muted">
                  {t('shared.questions.prefillHint')}
                </span>
              </div>
            </FieldRow>
          ) : null}
        </div>
      ) : null}
      {has('slide') ? (
        <FieldRow label={t('shared.questions.slide')} htmlFor={id('slide')}>
          <Input id={id('slide')} type="number" min={1} className="w-24" value={field.slide ?? ''} onChange={(e) => onPatch({ slide: e.target.value === '' ? undefined : Number(e.target.value) })} />
        </FieldRow>
      ) : null}
    </>
  );
}

const takesYes = (field: FormField | undefined) => field !== undefined && (field.type === 'consent' || (field.type === 'checkbox' && (field.options ?? []).length === 0));

function WantedAnswers({ asked, wanted, onChange }: { asked: FormField | undefined; wanted: unknown; onChange: (wanted: unknown) => void }) {
  const { t } = useApp();
  const list: unknown[] = Array.isArray(wanted) ? wanted : [wanted];
  const choices = takesYes(asked) ? [true, false] : (asked?.options ?? []);
  if (choices.length === 0)
    return <Input aria-label={t('shared.questions.equals')} placeholder={t('shared.questions.equals')} value={list.map((v) => (typeof v === 'string' ? v : JSON.stringify(v))).join(', ')} onChange={(e) => onChange(e.target.value === 'true' ? true : e.target.value === 'false' ? false : e.target.value)} />;
  const ticked = (choice: unknown) => list.some((v) => sameAnswer(v, choice));
  const tick = (choice: unknown, on: boolean) => {
    const next = choices.filter((c) => (c === choice ? on : ticked(c)));
    onChange(next.length === 1 ? next[0] : next);
  };
  return (
    <div role="group" aria-label={t('shared.questions.equals')} className="flex max-h-48 flex-col gap-2 overflow-y-auto pb-1" data-testid="field-show-when-answers">
      {choices.map((choice) => (
        <label key={String(choice)} className="flex items-start gap-2 text-body text-text">
          <Checkbox className="mt-0.5" checked={ticked(choice)} onCheckedChange={(on) => tick(choice, on === true)} />
          <span className="min-w-0 break-words">{choice === true ? t('records.value.yes') : choice === false ? t('records.value.no') : choice}</span>
        </label>
      ))}
    </div>
  );
}

function OptionsInput({ id, options, onChange }: { id: string; options: string[]; onChange: (options: string[]) => void }) {
  const { t } = useApp();
  const [text, setText] = useState(options.join('\n'));
  return (
    <Textarea
      id={id}
      rows={4}
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        onChange(e.target.value.split('\n').map((o) => o.trim()).filter(Boolean));
      }}
      placeholder={t('shared.questions.optionsHint')}
      data-testid="field-options"
    />
  );
}

function ConsentSettings({ field, adTracking, id, onPatch }: { field: FormField; adTracking: boolean; id: (part: string) => string; onPatch: (next: FieldPatch) => void }) {
  const { t } = useApp();
  const consent = field.consent ?? { channel: 'email' as const, purpose: 'marketing', wording: '' };
  const set = (next: Partial<NonNullable<FormField['consent']>>) => onPatch({ consent: { ...consent, ...next } });
  return (
    <>
      {consent.purpose === 'informational:ad-tracking' ? null : (
        <FieldRow label={t('shared.questions.consentChannel')} htmlFor={id('channel')}>
          <Select value={consent.channel} onValueChange={(value) => set({ channel: value as NonNullable<FormField['consent']>['channel'] })}>
            <SelectTrigger id={id('channel')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(['sms', 'email', 'whatsapp', 'call'] as const).map((channel) => (
                <SelectItem key={channel} value={channel}>
                  {t(`shared.questions.consentChannel.${channel}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      )}
      <FieldRow label={t('shared.questions.consentPurpose')} htmlFor={id('purpose')}>
        <PurposeSelect id={id('purpose')} value={consent.purpose} adTracking={adTracking} onChange={(purpose) => set({ purpose })} />
      </FieldRow>
      <FieldRow label={t('shared.questions.consentWording')} htmlFor={id('wording')}>
        <Textarea id={id('wording')} rows={3} value={consent.wording} onChange={(e) => set({ wording: e.target.value })} data-testid="field-consent-wording" />
      </FieldRow>
      <FieldRow label={t('shared.questions.consentTicked')} htmlFor={id('ticked')}>
        <Switch id={id('ticked')} checked={consent.checkedByDefault === true} onCheckedChange={(on) => set({ checkedByDefault: on ? true : undefined })} data-testid="field-consent-ticked" />
      </FieldRow>
    </>
  );
}

type PaymentKind = 'sold' | 'amount' | 'donation';

function PaymentSettings({ field, id, onPatch, undelivered }: { field: FormField; id: (part: string) => string; onPatch: (next: FieldPatch) => void; undelivered: boolean }) {
  const { t } = useApp();
  const payment = field.payment ?? {};
  const kind: PaymentKind = payment.priceIds ? 'sold' : payment.donation ? 'donation' : 'amount';
  const given = payment.donation?.minimum ?? payment.amount;
  const own = useOwnCurrency() ?? '';
  const money = given ?? { amountMicros: 0, currency: own };
  const set = (nextKind: PaymentKind, amountMicros: number, currency: string) =>
    onPatch({ payment: { ...(payment.tax ? { tax: true } : {}), ...(nextKind === 'sold' ? { priceIds: [] } : nextKind === 'donation' ? { donation: { minimum: { amountMicros, currency } } } : { amount: { amountMicros, currency } }) } });
  return (
    <>
      <FieldRow label={t('shared.questions.paymentKind')} htmlFor={id('kind')}>
        <Select value={kind} onValueChange={(value) => set(value as PaymentKind, money.amountMicros, money.currency)}>
          <SelectTrigger id={id('kind')} data-testid="field-payment-kind">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="sold">{t('shared.questions.paymentSold')}</SelectItem>
            <SelectItem value="amount">{t('shared.questions.paymentAmount')}</SelectItem>
            <SelectItem value="donation">{t('shared.questions.paymentDonation')}</SelectItem>
          </SelectContent>
        </Select>
      </FieldRow>
      {kind === 'sold' ? (
        <SoldItems payment={payment} id={id} undelivered={undelivered} onChange={(next) => onPatch({ payment: next })} />
      ) : (
        <FieldRow label={kind === 'donation' ? t('shared.questions.paymentMinimum') : t('shared.questions.paymentPrice')} htmlFor={id('amount')}>
          <div className="flex gap-2">
            <MoneyInput id={id('amount')} disabled={money.currency === '' && !given} value={given?.amountMicros ?? null} currency={money.currency} onChange={(micros) => set(kind, micros ?? 0, money.currency)} className="flex-1" />
            <Input aria-label={t('shared.questions.currency')} className="w-20 font-mono uppercase" maxLength={3} value={money.currency} onChange={(e) => set(kind, money.amountMicros, e.target.value.toUpperCase())} />
          </div>
        </FieldRow>
      )}
      <FieldRow label={t('shared.questions.paymentTax')} htmlFor={id('tax')}>
        <div className="flex min-h-control items-center">
          <Switch
            id={id('tax')}
            checked={payment.tax === true}
            onCheckedChange={(on) => {
              const next = { ...payment };
              if (on) next.tax = true;
              else delete next.tax;
              onPatch({ payment: next });
            }}
          />
        </div>
      </FieldRow>
    </>
  );
}
