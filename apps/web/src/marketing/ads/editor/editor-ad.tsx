// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Image as ImageIcon, Plus, Tag as TagIcon, Trash2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import type { ToolOutput } from '../../../api/tools.generated.ts';
import type { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import { MediaPicker } from '../../../money/media-picker.tsx';
import { lineAdapter } from '../../../money/email/write-adapters.ts';
import { WriteWithAi, textareaAdapter, type WritePlace } from '../../../shared/write-with-ai.tsx';
import { AdShown } from '../ad-shown.tsx';
import { ApprovalCard, ApprovalRequired } from '../../common.tsx';
import type { AdAccountRow, AdRules } from '../common.tsx';
import { atNetwork, BLANK_CARD, creativeFor, creativesOfAd, differsByPlacement, merged, modelOf, withModel, type Ad, type AdPatch, type AdSet, type Campaign, type Creatives, type LeadFormInput, type TextModel } from './editor-model.ts';
import { GoogleLeadForm } from './google-lead-form.tsx';
import { Counter, LeadFormField, LeadMapping } from './editor-lead-form.tsx';
import { Field, FigureStrip, LevelNotices, RefusalNotice, Section, Segmented, useWord } from './editor-parts.tsx';
import { AdPreview } from './editor-preview.tsx';
import { LinkField } from '../../../shared/link-field.tsx';

type CustomValue = ToolOutput<'custom-values.list'>['customValues'][number];

export interface AdFormProps {
  saved: Ad;
  patch: AdPatch;
  onPatch: (next: AdPatch) => void;
  set: AdSet;
  campaign: Campaign;
  account: AdAccountRow;
  rules: AdRules;
  error: ToolCallError | null;
  saveFirst: () => Promise<boolean>;
}

export function pageNameOf(account: AdAccountRow, pageRef: string | null): string {
  return account.pages.find((p) => p.ref === (pageRef ?? account.defaultPageRef))?.name ?? account.pages[0]?.name ?? account.name;
}

export function previewPlacements(rules: AdRules, set: AdSet): string[] {
  if (set.placements && set.placements.length > 0) return set.placements;
  return rules.placementChoices.length > 0 ? rules.placementChoices : rules.placements;
}

function TagField({ value, onChange, multiline, label, maxLength, customValues, onRemove, canRemove, place, testId }: { value: string; onChange: (value: string) => void; multiline: boolean; label: string; maxLength: number; customValues: readonly CustomValue[]; onRemove: () => void; canRemove: boolean; place: WritePlace; testId: string }) {
  const { t } = useApp();
  const input = useRef<HTMLInputElement | null>(null);
  const area = useRef<HTMLTextAreaElement | null>(null);
  const insert = (reference: string) => {
    const el = multiline ? area.current : input.current;
    const at = el?.selectionStart ?? value.length;
    const to = el?.selectionEnd ?? at;
    onChange(`${value.slice(0, at)}${reference}${value.slice(to)}`);
  };
  return (
    <div className="flex items-start gap-2" data-testid={testId}>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        {multiline ? (
          <Textarea ref={area} rows={3} data-testid={`${testId}-input`} aria-label={label} value={value} onChange={(e) => onChange(e.target.value)} aria-invalid={value.length > maxLength || undefined} />
        ) : (
          <Input ref={input} data-testid={`${testId}-input`} aria-label={label} value={value} onChange={(e) => onChange(e.target.value)} aria-invalid={value.length > maxLength || undefined} />
        )}
        <span className="self-end">
          <Counter n={value.length} max={maxLength} />
        </span>
      </div>
      <span className="flex h-control items-center">
        <WriteWithAi
          compact
          adapter={multiline ? textareaAdapter(() => area.current, () => value, onChange) : lineAdapter(() => input.current, () => value, onChange)}
          example={t('ads.editor.writeAiExample', { max: maxLength })}
          place={place}
          testId={`${testId}-write-ai`}
        />
      </span>
      <Menu>
        <MenuTrigger asChild>
          <Button size="icon" variant="ghost" aria-label={t('ads.editor.insertValue', { field: label })} data-testid={`${testId}-tag`}>
            <Icon icon={TagIcon} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent className="max-h-80 overflow-y-auto">
          <MenuLabel>{t('ads.editor.customValues')}</MenuLabel>
          {customValues.length === 0 ? <MenuItem disabled>{t('ads.editor.noCustomValues')}</MenuItem> : null}
          {customValues.map((v) => (
            <MenuItem key={v.id} onSelect={() => insert(v.reference)} data-testid={`${testId}-value-${v.id}`}>
              <span className="flex min-w-0 flex-col">
                <span className="truncate">{v.name}</span>
                <span className="truncate text-small text-text-muted">{v.value}</span>
              </span>
            </MenuItem>
          ))}
        </MenuContent>
      </Menu>
      <Button size="icon" variant="ghost" aria-label={t('ads.editor.removeNamed', { name: label })} disabled={!canRemove} onClick={onRemove} data-testid={`${testId}-remove`}>
        <Icon icon={Trash2} size="sm" />
      </Button>
    </div>
  );
}

function TextList({ label, values, min, max, maxLength, multiline, addLabel, onChange, customValues, place, testId }: { label: string; values: string[]; min: number; max: number; maxLength: number; multiline: boolean; addLabel: string; onChange: (values: string[]) => void; customValues: readonly CustomValue[]; place: WritePlace; testId: string }) {
  const { t } = useApp();
  const [removed, setRemoved] = useState(0);
  const least = Math.max(1, min);
  const shown = values.length >= least ? values : [...values, ...Array.from({ length: least - values.length }, () => '')];
  return (
    <Field label={label} testId={testId}>
      <div className="flex flex-col gap-2">
        {shown.map((v, i) => (
          <TagField
            key={`${removed}-${i}`}
            value={v}
            multiline={multiline}
            label={shown.length > 1 ? t('ads.editor.numbered', { name: label, n: i + 1 }) : label}
            maxLength={maxLength}
            customValues={customValues}
            canRemove={shown.length > least}
            onChange={(next) => onChange(shown.map((x, j) => (j === i ? next : x)))}
            onRemove={() => {
              setRemoved((n) => n + 1);
              onChange(shown.filter((_, j) => j !== i));
            }}
            place={place}
            testId={`${testId}-${i}`}
          />
        ))}
        {shown.length < max ? (
          <Button size="sm" variant="ghost" className="w-fit text-text-accent" onClick={() => onChange([...shown, ''])} data-testid={`${testId}-add`}>
            <Icon icon={Plus} size="sm" />
            {addLabel}
          </Button>
        ) : null}
      </div>
    </Field>
  );
}

function PictureChoice({ url, onPick, onRemove, testId, label }: { url: string | null; onPick: (url: string) => void; onRemove: () => void; testId: string; label: string }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <div className="flex items-center gap-3" data-testid={testId}>
      {url ? (
        <img src={url} alt="" className="size-20 shrink-0 rounded-md border border-border object-cover" />
      ) : (
        <span className="flex size-20 shrink-0 items-center justify-center rounded-md border border-dashed border-border-strong bg-surface-subtle text-text-muted">
          <Icon icon={ImageIcon} size="md" />
        </span>
      )}
      <div className="flex flex-wrap gap-2">
        <Button size="sm" onClick={() => setOpen(true)} aria-label={url ? t('ads.editor.changePictureOf', { name: label }) : t('ads.editor.choosePictureOf', { name: label })} data-testid={`${testId}-choose`}>
          {url ? t('ads.editor.changePicture') : t('ads.editor.choosePicture')}
        </Button>
        {url ? (
          <Button size="sm" variant="ghost" onClick={onRemove} data-testid={`${testId}-remove`}>
            {t('ads.editor.removePicture')}
          </Button>
        ) : null}
      </div>
      <MediaPicker
        open={open}
        onOpenChange={setOpen}
        accept="image/*"
        onPick={(files) => {
          const file = files[0];
          if (file) onPick(file.url);
        }}
      />
    </div>
  );
}

export function AdForm({ saved, patch, onPatch, set, campaign, account, rules, error, saveFirst }: AdFormProps) {
  const { t } = useApp();
  const word = useWord();
  const view = merged(saved, patch);
  const fixed = atNetwork(saved);
  const change = (c: AdPatch) => onPatch({ ...patch, ...c });
  const creatives: Creatives = patch.creatives ?? creativesOfAd(saved);
  const placements = rules.placements.length > 0 ? rules.placements : Object.keys(creatives);
  const [perPlacement, setPerPlacement] = useState(() => differsByPlacement(creatives, placements));
  const [placement, setPlacement] = useState<string>(placements[0] ?? 'feed');
  const editing = perPlacement ? placement : null;
  const model: TextModel = modelOf(creativeFor(creatives, placements, editing));
  const setModel = (m: Partial<TextModel>) => change({ creatives: withModel(creatives, placements, editing, { ...model, ...m }) });
  const customValues = useToolQuery('custom-values.list', {}).data?.customValues ?? [];
  const detail = useToolQuery('ads.get', { id: saved.id });
  const leadForm = (patch.leadForm !== undefined ? patch.leadForm : saved.leadForm) as LeadFormInput | null;
  const leadFormRef = patch.leadFormRef !== undefined ? patch.leadFormRef : saved.leadFormRef;
  const needsForm = rules.leadObjectives.includes(campaign.objective) || set.conversionLocation === 'instant-form';
  const pageName = pageNameOf(account, set.pageRef);
  const descriptions = rules.descriptions;
  const carousel = rules.carousel;
  const problem = (path: string) => error?.fieldMessage(path) ?? null;
  const open = !saved.outside && ['draft', 'waiting-approval', 'failed'].includes(saved.status);

  const asked = detail.data?.approvalRequest?.status === 'waiting';
  const approval = !saved.outside && detail.data ? (
    <ApprovalCard campaignId={saved.id} request={detail.data.approvalRequest} contentVersion={detail.data.contentVersion} open={open} beforeAsk={saveFirst}>
      {detail.data.toApprove ? <AdShown ad={asked ? detail.data.toApprove : { ...detail.data.toApprove, creatives: {} }} /> : null}
    </ApprovalCard>
  ) : null;
  return (
    <div className="@container" data-testid="ads-editor-ad">
      <div className="flex flex-col gap-6 @3xl:flex-row">
        <div className="flex min-w-0 flex-1 flex-col gap-6">
          <LevelNotices delivery={saved.delivery} reason={saved.deliveryReason} conflict={saved.conflict} />
          <ApprovalRequired error={error} />
          <RefusalNotice error={error} shown={['name', 'leadForm', 'leadFormRef', 'creatives']} />
          {asked ? approval : null}
          {fixed ? <FigureStrip kind="ad" id={saved.id} currency={saved.currency} timeZone={account.timeZone} /> : null}
          <Section>
            <Field id="ads-editor-ad-name" label={t('ads.editor.adName')} required error={problem('name')}>
              <Input id="ads-editor-ad-name" value={view.name} onChange={(e) => change({ name: e.target.value })} data-testid="ads-editor-ad-name" />
            </Field>
            {account.network === 'google-ads' ? (
              <GoogleLeadForm form={leadForm} fixed={fixed} name={view.name} onChange={(form) => change({ leadForm: form, leadFormRef: null })} error={problem('leadForm')} />
            ) : needsForm || leadForm !== null || leadFormRef !== null ? (
              <LeadFormField
                adAccountId={account.id}
                pageRef={set.pageRef}
                leadForm={leadForm}
                leadFormRef={leadFormRef}
                onChange={(next) => change({ leadForm: next.leadForm, leadFormRef: next.leadFormRef })}
                fixed={fixed}
                adName={view.name}
                pageName={pageName}
                picture={model.carousel ? (model.cards[0]?.mediaUrl ?? null) : model.mediaUrl}
                error={problem('leadForm') ?? problem('leadFormRef')}
              />
            ) : null}
          </Section>
          <Section title={t('ads.editor.textAndMedia')} testId="ads-editor-text">
            {problem('creatives') ? (
              <p role="alert" className="text-small text-danger">
                {problem('creatives')}
              </p>
            ) : null}
            {placements.length > 1 ? (
              <div className="flex flex-col gap-2">
                <label className="flex items-start gap-2">
                  <Checkbox
                    className="mt-0.5"
                    checked={perPlacement}
                    onCheckedChange={(c) => {
                      const on = c === true;
                      setPerPlacement(on);
                      if (!on) change({ creatives: withModel(creatives, placements, null, model) });
                    }}
                    data-testid="ads-editor-per-placement"
                  />
                  <span className="text-body-medium text-text">{t('ads.editor.perPlacement')}</span>
                </label>
                {perPlacement ? <Segmented value={placement} options={placements.map((p) => ({ value: p, label: word('ads.editor.placement', p) }))} onChange={setPlacement} label={t('ads.editor.placementEditing')} testId="ads-editor-placement-tab" /> : null}
              </div>
            ) : null}
            <TextList
              label={t('ads.editor.texts')}
              values={model.texts}
              min={rules.texts.min}
              max={rules.texts.max}
              maxLength={rules.maxText}
              multiline
              addLabel={t('ads.editor.addText')}
              onChange={(texts) => setModel({ texts })}
              customValues={customValues}
              place={{ kind: 'ad-primary-text', maxCharacters: rules.maxText }}
              testId="ads-editor-texts"
            />
            <TextList
              label={t('ads.editor.headlines')}
              values={model.headlines}
              min={rules.headlines.min}
              max={rules.headlines.max}
              maxLength={rules.maxHeadline}
              multiline={false}
              addLabel={t('ads.editor.addHeadline')}
              onChange={(headlines) => setModel({ headlines })}
              customValues={customValues}
              place={{ kind: 'ad-headline', maxCharacters: rules.maxHeadline }}
              testId="ads-editor-headlines"
            />
            {descriptions ? (
              <TextList
                label={t('ads.editor.descriptions')}
                values={model.descriptions}
                min={descriptions.min}
                max={descriptions.max}
                maxLength={descriptions.maxLength}
                multiline={false}
                addLabel={t('ads.editor.addDescription')}
                onChange={(next) => setModel({ descriptions: next })}
                customValues={customValues}
                place={{ kind: 'ad-description', maxCharacters: descriptions.maxLength }}
                testId="ads-editor-descriptions"
              />
            ) : null}
            <div className="grid gap-4 sm:grid-cols-2">
              <Field id="ads-editor-link" label={t('ads.editor.link')} required={rules.needsLink}>
                <LinkField id="ads-editor-link" label={t('ads.editor.link')} placeholder={t('ads.editor.linkPlaceholder')} value={model.link} onChange={(link) => setModel({ link })} testId="ads-editor-link" />
              </Field>
              {rules.callsToAction ? (
                <Field id="ads-editor-cta" label={t('ads.editor.cta')}>
                  <Select value={model.callToAction ?? 'none'} onValueChange={(v) => setModel({ callToAction: v === 'none' ? null : v })}>
                    <SelectTrigger id="ads-editor-cta" data-testid="ads-editor-cta">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="none">{t('ads.editor.noCta')}</SelectItem>
                      {rules.callsToAction.map((c) => (
                        <SelectItem key={c} value={c}>
                          {word('ads.editor.cta', c)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
              ) : null}
            </div>
            <Field label={t('ads.editor.media')} {...(model.carousel && carousel ? { help: t('ads.editor.cardsHint', { min: carousel.min, max: carousel.max }) } : {})} testId="ads-editor-media">
              {carousel ? (
                <Segmented
                  value={model.carousel ? 'carousel' : 'single'}
                  options={[
                    { value: 'single', label: t('ads.editor.single') },
                    { value: 'carousel', label: t('ads.editor.carousel') },
                  ]}
                  onChange={(v) => setModel(v === 'carousel' ? { carousel: true, cards: model.cards.length >= carousel.min ? model.cards : [...model.cards, ...Array.from({ length: carousel.min - model.cards.length }, () => ({ ...BLANK_CARD, mediaUrl: model.mediaUrl }))] } : { carousel: false })}
                  label={t('ads.editor.media')}
                  testId="ads-editor-media-type"
                />
              ) : null}
              {model.carousel && carousel ? (
                <ol className="flex flex-col gap-3" data-testid="ads-editor-cards">
                  {model.cards.map((card, i) => {
                    const setCard = (c: Partial<typeof card>) => setModel({ cards: model.cards.map((k, j) => (j === i ? { ...k, ...c } : k)) });
                    const name = t('ads.editor.cardNumber', { n: i + 1 });
                    return (
                      <li key={i} className="flex flex-col gap-3 rounded-md border border-border bg-surface-subtle p-3" data-testid={`ads-editor-card-${i}`}>
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-body-medium text-text">{name}</span>
                          <Button size="icon-sm" variant="ghost" aria-label={t('ads.editor.removeNamed', { name })} disabled={model.cards.length <= carousel.min} onClick={() => setModel({ cards: model.cards.filter((_, j) => j !== i) })} data-testid={`ads-editor-card-${i}-remove`}>
                            <Icon icon={Trash2} size="sm" />
                          </Button>
                        </div>
                        <PictureChoice url={card.mediaUrl} label={name} onPick={(url) => setCard({ mediaUrl: url })} onRemove={() => setCard({ mediaUrl: null })} testId={`ads-editor-card-${i}-picture`} />
                        <div className="grid gap-3 sm:grid-cols-2">
                          <div className="flex flex-col gap-1">
                            <Input data-testid={`ads-editor-card-${i}-headline`} aria-label={t('ads.editor.cardHeadline', { n: i + 1 })} placeholder={t('ads.editor.headlinePlaceholder')} value={card.headline} onChange={(e) => setCard({ headline: e.target.value })} aria-invalid={card.headline.length > rules.maxHeadline || undefined} />
                            <span className="self-end">
                              <Counter n={card.headline.length} max={rules.maxHeadline} />
                            </span>
                          </div>
                          <Input type="url" data-testid={`ads-editor-card-${i}-link`} aria-label={t('ads.editor.cardLink', { n: i + 1 })} placeholder={t('ads.editor.linkPlaceholder')} value={card.link} onChange={(e) => setCard({ link: e.target.value })} />
                          <Input className="sm:col-span-2" data-testid={`ads-editor-card-${i}-description`} aria-label={t('ads.editor.cardDescription', { n: i + 1 })} placeholder={t('ads.editor.descriptionPlaceholder')} value={card.description} onChange={(e) => setCard({ description: e.target.value })} />
                        </div>
                      </li>
                    );
                  })}
                  {model.cards.length < carousel.max ? (
                    <li>
                      <Button size="sm" variant="ghost" className="text-text-accent" onClick={() => setModel({ cards: [...model.cards, BLANK_CARD] })} data-testid="ads-editor-add-card">
                        <Icon icon={Plus} size="sm" />
                        {t('ads.editor.addCard')}
                      </Button>
                    </li>
                  ) : null}
                </ol>
              ) : (
                <PictureChoice url={model.mediaUrl} label={view.name} onPick={(url) => setModel({ mediaUrl: url })} onRemove={() => setModel({ mediaUrl: null })} testId="ads-editor-picture" />
              )}
            </Field>
          </Section>
          <Section>
            <Field id="ads-editor-ad-notes" label={t('ads.editor.notes')}>
              <Textarea id="ads-editor-ad-notes" rows={3} value={view.notes} onChange={(e) => change({ notes: e.target.value })} data-testid="ads-editor-ad-notes" />
            </Field>
          </Section>
          {asked ? null : approval}
          {fixed && (saved.leadForm !== null || saved.leadFormRef !== null) ? <LeadMapping source={{ adId: saved.id }} questions={saved.leadForm?.questions ?? []} /> : null}
        </div>
        <aside className="w-full shrink-0 @3xl:sticky @3xl:top-0 @3xl:w-80 @3xl:self-start @5xl:w-92">
          <AdPreview creativeFor={(p) => creativeFor(creatives, placements, placements.includes(p) ? p : editing)} placements={previewPlacements(rules, set)} pageName={pageName} />
        </aside>
      </div>
    </div>
  );
}
