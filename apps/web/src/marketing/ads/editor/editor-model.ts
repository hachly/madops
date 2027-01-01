// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolInput, ToolOutput } from '../../../api/tools.generated.ts';
import { addMicros } from '../../../i18n/format.ts';

export type Campaign = ToolOutput<'ad-campaigns.get'>;
export type AdSet = ToolOutput<'ad-sets.list'>['adSets'][number];
export type Ad = ToolOutput<'ads.list'>['ads'][number];
export type Budget = { kind: 'daily' | 'lifetime'; amountMicros: number };

export type CampaignPatch = Omit<ToolInput<'ad-campaigns.update'>, 'id'>;
export type SetPatch = Omit<ToolInput<'ad-sets.update'>, 'id'>;
export type AdPatch = Omit<ToolInput<'ads.update'>, 'id'>;
export type CreativeInput = NonNullable<AdPatch['creatives']>[string];
export type Creatives = Record<string, CreativeInput>;
export type LeadFormInput = NonNullable<AdPatch['leadForm']>;
export type Targeting = NonNullable<SetPatch['targeting']>;
export type ThankYouAction = NonNullable<LeadFormInput['thankYou']>['callToAction'];

export interface Drafts {
  campaign: CampaignPatch;
  sets: Record<string, SetPatch>;
  ads: Record<string, AdPatch>;
}

export const NO_DRAFTS: Drafts = { campaign: {}, sets: {}, ads: {} };

export const atNetwork = (level: { delivery: string; outside: boolean }): boolean => level.outside || level.delivery !== 'draft';

const nonEmpty = (s: string) => s.trim() !== '';
const orNull = (s: string | null | undefined): string | null => (s === undefined || s === null || s.trim() === '' ? null : s);
const instant = (v: unknown): string | null => (typeof v === 'string' && v !== '' && !Number.isNaN(Date.parse(v)) ? new Date(v).toISOString() : null);

const cardsOf = (c: CreativeInput) => (c.cards ?? []).map((k) => ({ mediaUrl: orNull(k.mediaUrl), headline: k.headline, description: orNull(k.description), link: orNull(k.link) }));

export function normCreative(c: CreativeInput | undefined): Record<string, unknown> | null {
  if (!c) return null;
  const cards = cardsOf(c);
  const out: Record<string, unknown> = { headline: c.headline, text: c.text, mediaUrl: cards.length > 0 ? null : orNull(c.mediaUrl), link: orNull(c.link), callToAction: orNull(c.callToAction) };
  const moreHeadlines = (c.moreHeadlines ?? []).filter(nonEmpty);
  const moreTexts = (c.moreTexts ?? []).filter(nonEmpty);
  const descriptions = (c.descriptions ?? []).filter(nonEmpty);
  if (moreHeadlines.length > 0) out['moreHeadlines'] = moreHeadlines;
  if (moreTexts.length > 0) out['moreTexts'] = moreTexts;
  if (descriptions.length > 0) out['descriptions'] = descriptions;
  if (cards.length > 0) out['cards'] = cards;
  return out;
}

export function normCreatives(c: Creatives | null | undefined): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(c ?? {})
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([placement, creative]) => [placement, normCreative(creative)]),
  );
}

export function normTargeting(t: Targeting | null | undefined): Targeting {
  const out: Targeting = {};
  if (!t) return out;
  if (t.countries && t.countries.length > 0) out.countries = t.countries;
  if (t.ageMin !== undefined) out.ageMin = t.ageMin;
  if (t.ageMax !== undefined) out.ageMax = t.ageMax;
  const keywords = (t.keywords ?? []).filter((k) => nonEmpty(typeof k === 'string' ? k : k.text));
  if (keywords.length > 0) out.keywords = keywords;
  if (t.places && t.places.length > 0) out.places = t.places.map((p) => ({ ref: p.ref, name: p.name, ...(p.kind ? { kind: p.kind } : {}), ...(p.exclude === true ? { exclude: true } : {}) }));
  if (t.genders && t.genders.length > 0) out.genders = t.genders;
  if (t.languages && t.languages.length > 0) out.languages = t.languages.map((l) => ({ ref: l.ref, name: l.name }));
  if (t.interests && t.interests.length > 0) out.interests = t.interests.map((l) => ({ ref: l.ref, name: l.name }));
  return out;
}

export function normLeadForm(f: unknown): LeadFormInput | null {
  if (!f || typeof f !== 'object') return null;
  const form = f as {
    name?: string;
    questions?: string[];
    consentWording?: string | null;
    businessName?: string;
    callToAction?: LeadFormInput['callToAction'];
    formType?: string;
    greeting?: { headline: string; description: string } | null;
    privacyPolicy?: { url: string; linkText?: string | null } | null;
    thankYou?: { headline: string; description: string; callToAction: string; buttonText: string; link?: string | null } | null;
  };
  const action = form.thankYou?.callToAction;
  return {
    ...(form.businessName !== undefined ? { businessName: form.businessName } : {}),
    ...(form.callToAction ? { callToAction: form.callToAction } : {}),
    name: (form.name ?? '').trim(),
    questions: (form.questions ?? []).map((q) => q.trim()).filter(nonEmpty),
    consentWording: orNull(form.consentWording),
    formType: form.formType === 'higher-intent' ? 'higher-intent' : 'more-volume',
    greeting: form.greeting && nonEmpty(form.greeting.headline) ? { headline: form.greeting.headline.trim(), description: form.greeting.description } : null,
    privacyPolicy: form.privacyPolicy && nonEmpty(form.privacyPolicy.url) ? { url: form.privacyPolicy.url.trim(), linkText: orNull(form.privacyPolicy.linkText) } : null,
    thankYou:
      form.thankYou && nonEmpty(form.thankYou.headline)
        ? {
            headline: form.thankYou.headline.trim(),
            description: form.thankYou.description,
            callToAction: action === 'call-business' || action === 'download' ? action : 'view-website',
            buttonText: form.thankYou.buttonText.trim(),
            link: orNull(form.thankYou.link),
          }
        : null,
  };
}

function sendable(c: Creatives): Creatives {
  const out: Creatives = {};
  for (const [placement, creative] of Object.entries(c)) {
    const cards = cardsOf(creative);
    out[placement] = {
      headline: creative.headline,
      text: creative.text,
      mediaUrl: cards.length > 0 ? null : orNull(creative.mediaUrl),
      link: orNull(creative.link),
      callToAction: orNull(creative.callToAction),
      moreHeadlines: (creative.moreHeadlines ?? []).filter(nonEmpty),
      moreTexts: (creative.moreTexts ?? []).filter(nonEmpty),
      descriptions: (creative.descriptions ?? []).filter(nonEmpty),
      ...(cards.length > 0 ? { cards } : {}),
    };
  }
  return out;
}

function norm(field: string, value: unknown): unknown {
  switch (field) {
    case 'name':
      return typeof value === 'string' ? value.trim() : value;
    case 'startsAt':
    case 'endsAt':
      return instant(value);
    case 'creatives':
      return normCreatives(value as Creatives);
    case 'targeting':
      return normTargeting(value as Targeting);
    case 'leadForm':
      return normLeadForm(value);
    case 'leadFormRef':
    case 'pageRef':
    case 'instagramRef':
    case 'conversionLocation':
    case 'audienceId':
      return typeof value === 'string' && value !== '' ? value : null;
    default:
      return value ?? null;
  }
}

function sent(field: string, value: unknown): unknown {
  return field === 'creatives' ? sendable(value as Creatives) : norm(field, value);
}

export function changedFields<P extends object>(patch: P | undefined, saved: object): Partial<P> {
  const out: Record<string, unknown> = {};
  const was = saved as Record<string, unknown>;
  for (const [field, value] of Object.entries(patch ?? {})) {
    if (value === undefined) continue;
    const asked = field === 'audienceId' && typeof was['audienceLeftOut'] === 'string';
    if (asked || JSON.stringify(norm(field, value)) !== JSON.stringify(norm(field, was[field]))) out[field] = sent(field, value);
  }
  return out as Partial<P>;
}

export const isDirty = (patch: object | undefined, saved: object): boolean => Object.keys(changedFields(patch, saved)).length > 0;

export function merged<T extends object, P extends object>(saved: T, patch: P | undefined): T {
  const out: Record<string, unknown> = Object.fromEntries(Object.entries(saved));
  for (const [field, value] of Object.entries(patch ?? {})) if (value !== undefined) out[field] = value;
  return out as T;
}

export interface TextModel {
  texts: string[];
  headlines: string[];
  descriptions: string[];
  link: string;
  callToAction: string | null;
  carousel: boolean;
  mediaUrl: string | null;
  cards: CardModel[];
}

export interface CardModel {
  mediaUrl: string | null;
  headline: string;
  description: string;
  link: string;
}

export const BLANK_CARD: CardModel = { mediaUrl: null, headline: '', description: '', link: '' };

export function modelOf(c: CreativeInput | undefined): TextModel {
  return {
    texts: [c?.text ?? '', ...(c?.moreTexts ?? [])],
    headlines: [c?.headline ?? '', ...(c?.moreHeadlines ?? [])],
    descriptions: [...(c?.descriptions ?? [])],
    link: c?.link ?? '',
    callToAction: c?.callToAction ?? null,
    carousel: c?.cards !== undefined && c.cards.length > 0,
    mediaUrl: c?.mediaUrl ?? null,
    cards: (c?.cards ?? []).map((k) => ({ mediaUrl: k.mediaUrl ?? null, headline: k.headline, description: k.description ?? '', link: k.link ?? '' })),
  };
}

export function creativeOf(m: TextModel): CreativeInput {
  return {
    headline: m.headlines[0] ?? '',
    text: m.texts[0] ?? '',
    mediaUrl: m.mediaUrl,
    link: m.link,
    callToAction: m.callToAction,
    moreHeadlines: m.headlines.slice(1),
    moreTexts: m.texts.slice(1),
    descriptions: m.descriptions,
    cards: m.carousel ? m.cards.map((k) => ({ mediaUrl: k.mediaUrl, headline: k.headline, description: k.description, link: k.link })) : [],
  };
}

export function differsByPlacement(creatives: Creatives, placements: readonly string[]): boolean {
  const first = placements[0];
  if (first === undefined) return false;
  const one = JSON.stringify(normCreative(creatives[first]));
  return placements.some((p) => JSON.stringify(normCreative(creatives[p])) !== one);
}

export function withModel(creatives: Creatives, placements: readonly string[], placement: string | null, model: TextModel): Creatives {
  const next: Creatives = { ...creatives };
  const creative = creativeOf(model);
  for (const p of placement === null ? placements : [placement]) next[p] = creative;
  return next;
}

export function creativeFor(creatives: Creatives, placements: readonly string[], placement: string | null): CreativeInput | undefined {
  return (placement !== null ? creatives[placement] : undefined) ?? (placements[0] !== undefined ? creatives[placements[0]] : undefined) ?? Object.values(creatives)[0];
}

export function creativesOfAd(ad: Ad): Creatives {
  const out: Creatives = {};
  for (const [placement, c] of Object.entries(ad.creatives)) {
    out[placement] = {
      headline: c.headline,
      text: c.text,
      mediaUrl: c.mediaUrl,
      link: c.link,
      callToAction: c.callToAction,
      ...(c.moreHeadlines ? { moreHeadlines: c.moreHeadlines } : {}),
      ...(c.moreTexts ? { moreTexts: c.moreTexts } : {}),
      ...(c.descriptions ? { descriptions: c.descriptions } : {}),
      ...(c.cards ? { cards: c.cards } : {}),
    };
  }
  return out;
}

export function published(campaign: Campaign, sets: readonly AdSet[], ads: readonly Ad[], going: readonly Ad[]): { campaign: Campaign; sets: AdSet[]; ads: Ad[] } {
  const changes = (ours: readonly Ad[]) => ours.flatMap((a) => a.askedChange ?? []);
  const budget = (at: Campaign['budgetAt'], ours: readonly Ad[], now: Campaign['budget']) => (campaign.budgetAt === at && changes(ours).find((c) => c.budget)?.budget) || now;
  const bidding = changes(going).find((c) => c.bidding)?.bidding;
  return {
    campaign: { ...campaign, budget: budget('campaign', going, campaign.budget), ...(bidding ? { bidding } : {}) },
    sets: sets.map((s) => {
      const ours = going.filter((a) => a.adSetId === s.id);
      return changes(ours).reduce<AdSet>((now, { endsAt, cpcBidMicros }) => ({ ...now, ...(endsAt === undefined ? {} : { endsAt }), ...(cpcBidMicros === undefined ? {} : { cpcBidMicros }) }), { ...s, budget: budget('ad-set', ours, s.budget) });
    }),
    ads: ads.map((a) => (going.includes(a) && a.askedChange?.creatives ? { ...a, creatives: a.askedChange.creatives } : a)),
  };
}

export function spendOf(campaign: Campaign, sets: readonly AdSet[]): { daily: number; lifetime: number } {
  const budgets: (Budget | null)[] = campaign.budgetAt === 'campaign' ? [campaign.budget] : sets.map((s) => s.budget);
  return {
    daily: addMicros(...budgets.filter((b): b is Budget => b?.kind === 'daily').map((b) => b.amountMicros)),
    lifetime: addMicros(...budgets.filter((b): b is Budget => b?.kind === 'lifetime').map((b) => b.amountMicros)),
  };
}

export const bandOf = (score: number): 'low' | 'medium' | 'high' => (score < 40 ? 'low' : score < 70 ? 'medium' : 'high');

export const PREFILLED_QUESTIONS = ['full_name', 'email', 'phone_number', 'first_name', 'last_name', 'city', 'company_name'] as const;

export const CONTACT_FIELDS = ['name', 'firstName', 'lastName', 'email', 'phone', 'city', 'companyName'] as const;

export function humanize(code: string): string {
  const words = code.replace(/[_-]+/g, ' ').trim().toLowerCase();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

export function hostOf(link: string): string {
  if (link.trim() === '') return '';
  try {
    return new URL(link.includes('://') ? link : `https://${link}`).host.replace(/^www\./, '');
  } catch {
    return '';
  }
}
