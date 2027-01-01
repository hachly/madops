// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { MetaLeadNotice } from '@mados/networks';
import type { Bidding, NetworkBidding } from './ad-bidding.ts';
import type { AdKeyword, SearchKeyword } from './ad-keywords.ts';

export type Refusal = {
  ok: false;
  reason: string;
  revoked?: true;
  gone?: true;
  unsure?: AdStep;
  made?: AdMade;
};

export type AdStep = 'campaign' | 'ad-set' | 'creative' | 'ad';

export interface AdMade {
  campaignRef?: string;
  adSetRef?: string;
  creativeRef?: string;
}

export interface SiteReview {
  id: string;
  rating: number;
  body: string;
  author: string;
  leftAt: string;
  reply: { body: string; at: string } | null;
  refused?: { body: string; why: string } | null;
}

export interface SiteLocation {
  ref: string;
  name: string;
  reviewUrl: string;
  reportUrl: string | null;
}

export interface SiteConnection {
  ok: true;
  location: SiteLocation;
  token: string;
  rights: readonly string[];
  locations?: readonly SiteLocation[];
  pending?: string;
  leftOut?: readonly { name: string; why: string }[];
}

export const MAX_CHOSEN_LOCATIONS = 25;

export interface Keeps {
  refreshDays: number;
  disconnectedDays: number;
}

export interface ReviewSite {
  name: string;
  label: string;
  kind: 'review-site' | 'business-profile';
  closedToOutsideAgents: boolean;
  keeps?: Keeps;
  automatedReplies?: false;
  signInUrl: string;
  signIn?: SocialSignIn;
  reportReasons: readonly string[] | null;
  connect(code: string, context?: SignInContext): Promise<SiteConnection | Refusal>;
  choose?(pending: string, place: SignInPlace, refs: readonly string[]): Promise<{ ok: true; locations: readonly SiteLocation[]; token: string; rights: readonly string[] } | Refusal>;
  reviews(token: string, ref: string): Promise<{ ok: true; reviews: readonly SiteReview[] } | Refusal>;
  reply(token: string, ref: string, reviewId: string, body: string): Promise<{ ok: true } | Refusal>;
  deleteReply(token: string, ref: string, reviewId: string): Promise<{ ok: true } | Refusal>;
  report(token: string, ref: string, reviewId: string, reason: string): Promise<{ ok: true } | Refusal>;
  revoke(token: string): Promise<void>;
  profile?: BusinessProfilePort;
}

export const WEEKDAYS = ['monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday', 'sunday'] as const;
export type Weekday = (typeof WEEKDAYS)[number];

export interface OpenSpan {
  opens: string;
  closes: string;
}

export interface BusinessDetails {
  name: string;
  categories: string[];
  hours: Partial<Record<Weekday, (OpenSpan & { closeDay?: Weekday | undefined })[]>>;
  specialHours: { date: string; spans: OpenSpan[] }[];
  description: string;
  phone: string | null;
  website: string | null;
  photos: { url: string; kind: string }[];
}

export type BusinessChange = Partial<Omit<BusinessDetails, 'photos'>>;

export interface BusinessProfilePort {
  get(token: string, ref: string): Promise<{ ok: true; details: BusinessDetails; pendingReview: boolean } | Refusal>;
  update(token: string, ref: string, change: BusinessChange): Promise<{ ok: true; details: BusinessDetails; pendingReview: boolean } | Refusal>;
}

export interface PostRules {
  maxText: number;
  maxImages: number;
  maxVideos: number;
  maxVideoSeconds: number | null;
  maxBytes: number | null;
  needsMedia: boolean;
  firstComment: boolean;
}

export interface NetworkPost extends NetworkPostLive {
  id: string;
  text: string;
  url: string;
  publishedAt: string;
  figures: Readonly<Record<string, number>>;
}

export interface SocialNetwork extends SocialNetworkLive {
  name: string;
  label: string;
  kind: 'page' | 'profile' | 'business-profile' | 'short-video';
  signInUrl: string;
  rules: PostRules;
  closedToOutsideAgents: boolean;
  keeps?: Keeps;
  outsideAgentsDraftOnly: boolean;
  connectsThrough?: string;
  connect(code: string, context?: SignInContext): Promise<{ ok: true; accounts: readonly { ref: string; name: string; network?: string }[]; token: string; rights: readonly string[]; direction?: SignInDirection } | Refusal>;
  remove(token: string, ref: string, postId: string): Promise<{ ok: true } | Refusal>;
  posts(token: string, ref: string, since?: string): Promise<({ ok: true; posts: readonly NetworkPost[] } & NetworkPostsLive) | Refusal>;
  postUrl(ref: string, postId: string): string;
  revoke(token: string): Promise<void>;
  release?(token: string, leaving: number): Promise<void>;
  spend?(code: string): Promise<void>;
  figures?: readonly string[];
  competitors?: boolean;
  publicAccount?(token: string, handle: string): Promise<{ ok: true; name: string; figures: Readonly<Record<string, number>> } | Refusal>;
  settings?: readonly PostSetting[];
}

export interface PostSetting {
  key: string;
  label: string;
  kind: 'choice' | 'switch' | 'text';
  choices?: readonly { value: string; label: string }[];
  maxLength?: number;
  unset: string;
  unsetValue?: boolean;
  help?: string;
  media?: 'image' | 'video';
}

export interface SocialPayload extends SocialPayloadLive {
  network: string;
  text: string;
  media: readonly { url: string; kind: 'image' | 'video' }[];
  link: string | null;
  firstComment: string | null;
}

export interface Listing {
  ref: string;
  name: string;
  address: string;
  rating: number | null;
  reviewCount: number;
}

export interface BusinessListings {
  name: string;
  find(name: string, city: string): Promise<{ ok: true; listing: Listing | null } | Refusal>;
  read(ref: string): Promise<{ ok: true; listing: Listing | null } | Refusal>;
}

export interface AdRules {
  createsPaused?: boolean;
  placements: readonly string[];
  objectives: readonly string[];
  leadObjectives: readonly string[];
  maxHeadline: number;
  maxText: number;
  minDailyBudgetMicros: number;
  minAudience: number;
  targeting?: readonly TargetingPart[];
  needsCountries?: boolean;
  headlines?: { min: number; max: number };
  texts?: { min: number; max: number };
  needsLink?: boolean;
  callsToAction?: readonly string[];
  budgetLevels?: readonly ('campaign' | 'ad-set')[];
  specialAdCategories?: readonly string[];
  conversionLocations?: readonly string[];
  placementChoices?: readonly string[];
  descriptions?: { min: number; max: number; maxLength: number };
  carousel?: { min: number; max: number };
  instagram?: boolean;
}

export type TargetingPart = 'countries' | 'age' | 'keywords' | 'genders' | 'languages' | 'places' | 'interests';

export interface TargetRef {
  ref: string;
  name: string;
}

export interface AdTargeting {
  countries?: readonly string[];
  places?: readonly (TargetRef & { kind?: string; exclude?: boolean })[];
  genders?: readonly ('male' | 'female')[];
  languages?: readonly TargetRef[];
  interests?: readonly TargetRef[];
  ageMin?: number;
  ageMax?: number;
  keywords?: readonly AdKeyword[];
}

export type AdLevel = 'campaign' | 'ad-set' | 'ad';

export interface AdParent {
  key: string;
  ref: string | null;
  name: string;
}

export interface AdCreative {
  headline: string;
  text: string;
  mediaUrl: string | null;
  link: string | null;
  callToAction: string | null;
  moreHeadlines?: string[];
  moreTexts?: string[];
  descriptions?: string[];
  cards?: { mediaUrl: string | null; headline: string; description: string | null; link: string | null }[];
}

export interface AdLeadForm {
  name: string;
  questions: string[];
  consentWording: string | null;
  businessName?: string;
  callToAction?: { type: string; description: string };
  formType?: 'more-volume' | 'higher-intent';
  greeting?: { headline: string; description: string } | null;
  privacyPolicy?: { url: string; linkText: string | null } | null;
  thankYou?: { headline: string; description: string; callToAction: 'view-website' | 'call-business' | 'download'; buttonText: string; link: string | null } | null;
}

export interface AdBudget {
  kind: 'daily' | 'lifetime';
  amountMicros: number;
  currency: string;
}

export interface AdSpec {
  key: string;
  name: string;
  objective: string;
  pageRef: string | null;
  budget: AdBudget;
  startsAt: string;
  endsAt: string | null;
  audienceRef: string | null;
  creatives: Readonly<Record<string, AdCreative>>;
  leadForm: AdLeadForm | null;
  leadFormRef?: string | null;
  leadWebhook?: { url: string; key: string };
  budgetAt?: 'campaign' | 'ad-set';
  shareBudget?: boolean;
  specialAdCategories?: readonly string[];
  instagramRef?: string | null;
  conversionLocation?: string | null;
  placements?: readonly string[] | null;
  creativeRef?: string | null;
  creativeUnsure?: true;
  campaign: AdParent & { bidding?: NetworkBidding; negativeKeywords?: readonly SearchKeyword[] };
  adSet: AdParent & { cpcBidMicros?: number | null };
  targeting?: AdTargeting;
}

export interface NetworkCampaign {
  bidding?: NetworkBidding;
  negativeKeywords?: SearchKeyword[];
  ref: string;
  key: string | null;
  name: string;
  objective: string;
  status: AdDelivery;
  reason: string | null;
  budget: AdBudget | null;
  updatedAt: string;
}

export interface NetworkAdSet {
  cpcBidMicros?: number | null;
  keywords?: AdKeyword[];
  ref: string;
  key: string | null;
  campaignRef: string;
  name: string;
  status: AdDelivery;
  reason: string | null;
  startsAt: string;
  endsAt: string | null;
  updatedAt: string;
  budget?: AdBudget | null;
}

export type AdDelivery = 'in-review' | 'active' | 'paused' | 'rejected' | 'ended';

export interface AdDay {
  day: string;
  spendMicros: number;
  impressions: number;
  clicks: number;
  results: number;
  leads?: number;
  conversions?: number;
}

export interface NetworkAd {
  ref: string;
  key: string | null;
  name: string;
  objective: string;
  status: AdDelivery;
  reason: string | null;
  budget: AdBudget;
  startsAt: string;
  endsAt: string | null;
  updatedAt: string;
  days: readonly AdDay[];
  leadFormRef: string | null;
  leadForm?: AdLeadForm | null;
  adSetRef: string;
}

export interface HashedPerson {
  emailSha256: string | null;
  phoneSha256: string | null;
}

export interface ConversionEvent {
  eventId: string;
  name: string;
  at: string;
  valueMicros: number | null;
  currency: string | null;
  person: HashedPerson;
  clickId: string | null;
  consent?: 'granted' | 'missing';
  datasetRef?: string;
  leadRef?: string;
}

export interface ConversionReply {
  ok: true;
  received?: number;
  messages?: readonly string[];
  trace?: string;
}

export interface NetworkLead {
  id: string;
  formRef: string;
  formName?: string;
  adRef: string | null;
  at: string;
  answers: Readonly<Record<string, string>>;
  conversation?: Readonly<Record<string, string>>;
  consent: { wording: string; accepted: boolean } | null;
}

export interface AdNetwork {
  name: string;
  label: string;
  signInUrl: string;
  closedToOutsideAgents: boolean;
  clickKinds?: readonly ('gclid' | 'fbclid' | 'msclkid' | 'ttclid')[];
  rules: AdRules;
  signIn?: SocialSignIn;
  connect(
    code: string,
    context?: SignInContext,
    accountId?: string,
  ): Promise<{ ok: true; accounts: readonly { ref: string; name: string; currency: string; timeZone: string; rights?: readonly string[] }[]; pages: readonly { ref: string; name: string }[]; token: string; rights: readonly string[] } | Refusal>;
  revoke(token: string): Promise<void>;
  publish(token: string, accountRef: string, ad: AdSpec): Promise<{ ok: true; ref: string; status: AdDelivery; reason: string | null; leadFormRef: string | null; campaignRef: string; adSetRef: string } | Refusal>;
  update(token: string, accountRef: string, ref: string, change: Partial<Pick<AdSpec, 'name' | 'budget' | 'endsAt' | 'creatives'>> & { bidding?: Bidding; cpcBidMicros?: number | null }, level?: AdLevel): Promise<{ ok: true; kept?: { bidding?: NetworkBidding; endsAt?: string | null } } | Refusal>;
  setStatus(token: string, accountRef: string, ref: string, status: 'active' | 'paused', level?: AdLevel): Promise<{ ok: true } | Refusal>;
  remove(token: string, accountRef: string, ref: string, level?: AdLevel): Promise<{ ok: true } | Refusal>;
  removeAudience(token: string, accountRef: string, ref: string, made: 'people' | 'source'): Promise<{ ok: true } | Refusal>;
  searchTargeting?(token: string, accountRef: string, kind: 'places' | 'languages' | 'interests', query: string): Promise<{ ok: true; results: readonly (TargetRef & { kind: string | null; detail: string | null })[] } | Refusal>;
  datasets?(token: string, accountRef: string): Promise<{ ok: true; datasets: readonly { ref: string; name: string; kind: string | null }[] } | Refusal>;
  createSourceAudience?(token: string, accountRef: string, name: string, source: { kind: 'website' | 'page' | 'lead-form'; ref: string; days: number }): Promise<{ ok: true; ref: string } | Refusal>;
  leadForms?(token: string, accountRef: string, pageRef: string): Promise<{ ok: true; forms: readonly { ref: string; name: string; status: string }[] } | Refusal>;
  ads(token: string, accountRef: string, since?: string, formsSyncedAt?: string): Promise<{ ok: true; hasLocalServices?: boolean; ads: readonly NetworkAd[]; campaigns: readonly NetworkCampaign[]; adSets: readonly NetworkAdSet[]; unchanged?: true } | Refusal>;
  clicks?(token: string, accountRef: string, clickIds: readonly string[]): Promise<{ ok: true; ads: Readonly<Record<string, string>> } | Refusal>;
  createAudience(token: string, accountRef: string, name: string, people: readonly HashedPerson[]): Promise<{ ok: true; ref: string } | Refusal>;
  replaceAudience(token: string, accountRef: string, ref: string, people: readonly HashedPerson[], leaving: readonly HashedPerson[]): Promise<{ ok: true } | Refusal>;
  lookalike?(token: string, accountRef: string, sourceRef: string, country: string, percent: number): Promise<{ ok: true; ref: string } | Refusal>;
  sendConversion(token: string, accountRef: string, event: ConversionEvent): Promise<ConversionReply | (Refusal & { retry?: true })>;
  lead?(token: string, notice: MetaLeadNotice): Promise<NetworkLead>;
  subscribeLeadPages?(token: string): Promise<void>;
  localServicesLeads?(token: string, accountRef: string): Promise<{ ok: true; leads: readonly NetworkLead[] } | Refusal>;
  accountFormLeads?(token: string, accountRef: string, since?: string): Promise<{ ok: true; leads: readonly NetworkLead[] } | Refusal>;
  leads(token: string, accountRef: string, formRef: string): Promise<{ ok: true; leads: readonly NetworkLead[] } | Refusal>;
}

export interface SignInPlace {
  accountId: string;
  subAccountId: string;
}

export interface SignInContext {
  place: SignInPlace;
  state: string | null;
}

export interface SignInDirection {
  version: number;
  givenAt: string;
}

export type SocialNetworkShape = Pick<SocialNetwork, 'name' | 'label' | 'kind'>;

export interface SocialSignIn {
  authorize(place: SignInPlace, origin: string | null): string | Promise<string>;
  checkState(state: string, place: SignInPlace): boolean;
}

export interface PostVersion {
  text: string;
  media: readonly { url: string; kind: 'image' | 'video'; seconds: number | null; bytes: number | null; name: string }[];
  link: string | null;
  firstComment: string | null;
  options?: Readonly<Record<string, string | number | boolean | null>>;
}

export interface VersionProblem {
  field: 'text' | 'media' | 'firstComment' | 'options';
  key?: string;
  message: string;
}

export interface SocialNetworkLive {
  signIn?: SocialSignIn;
  check?(version: PostVersion): readonly VersionProblem[];
}

export interface NetworkPostLive {
  sentAs?: string;
}

export interface NetworkPostsLive {
  readTo?: string;
  failed?: readonly { sentAs: string; reason: string }[];
  commentsFailed?: readonly { postId: string; reason: string }[];
}

export interface SocialPayloadLive {
  details?: readonly { seconds: number | null; bytes: number | null; name: string }[];
  options?: Readonly<Record<string, unknown>>;
}
