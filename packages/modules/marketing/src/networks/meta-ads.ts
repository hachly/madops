// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomInt } from 'node:crypto';
import type { AdBudget, AdCreative, AdDay, AdDelivery, AdLeadForm, AdMade, AdNetwork, AdRules, AdSpec, AdStep, AdTargeting, HashedPerson, NetworkAd, NetworkAdSet, NetworkCampaign, NetworkLead, TargetRef } from '../providers.ts';
import { fingerprint, type RefreshPolicy, type Tokens } from './grants.ts';
import { Trouble, Unreached, callerFor, cut, kindOfStatus, num, obj, refusalOf, retryAfter, str, type Answer } from './http.ts';
import { graphNext, type AdapterDeps, type AppCredentials } from './live.ts';

const NAME = 'meta-ads';
const LABEL = 'Meta (Facebook and Instagram)';
const SCOPES = ['ads_management', 'ads_read', 'business_management', 'leads_retrieval', 'pages_manage_ads', 'pages_manage_metadata', 'pages_read_engagement', 'pages_show_list'];
const SYSTEM_USER = 'system-user';
const ADS_ONLY = ['ads_management', 'ads_read', 'leads_retrieval', 'pages_manage_ads'];
const DAY_MS = 86_400_000;
const WINDOW_DAYS = 37;
const KEY_LABEL = 'mados:';
const LEAD_FIELDS = 'id,created_time,ad_id,form_id,field_data,custom_disclaimer_responses';
const CONSENT_KEY = 'mados_consent';
const MAX_PAGES = 200;
const BATCH = 10_000;
const BIG = 8 * 1024 * 1024;
const TOO_MUCH = '100/1487534';
const REVOKED_SUBCODES = new Set([458, 459, 460, 463, 464, 467, 492]);
const THROTTLED = new Set([4, 17, 32, 341, 613]);

const OBJECTIVES: Readonly<Record<string, { objective: string; goal: string }>> = {
  traffic: { objective: 'OUTCOME_TRAFFIC', goal: 'LINK_CLICKS' },
  leads: { objective: 'OUTCOME_LEADS', goal: 'LEAD_GENERATION' },
  awareness: { objective: 'OUTCOME_AWARENESS', goal: 'REACH' },
  engagement: { objective: 'OUTCOME_ENGAGEMENT', goal: 'POST_ENGAGEMENT' },
};

const OURS: Readonly<Record<string, string>> = {
  OUTCOME_TRAFFIC: 'traffic',
  OUTCOME_LEADS: 'leads',
  OUTCOME_AWARENESS: 'awareness',
  OUTCOME_ENGAGEMENT: 'engagement',
  OUTCOME_SALES: 'sales',
  OUTCOME_APP_PROMOTION: 'app-promotion',
  LINK_CLICKS: 'traffic',
  LEAD_GENERATION: 'leads',
  REACH: 'awareness',
  BRAND_AWARENESS: 'awareness',
  POST_ENGAGEMENT: 'engagement',
  PAGE_LIKES: 'engagement',
  CONVERSIONS: 'sales',
};

const CALLS_TO_ACTION = ['LEARN_MORE', 'SIGN_UP', 'BOOK_NOW', 'CONTACT_US', 'GET_QUOTE', 'SHOP_NOW', 'APPLY_NOW', 'SUBSCRIBE', 'DOWNLOAD'];
const LEAD_CALLS = new Set(['APPLY_NOW', 'DOWNLOAD', 'GET_QUOTE', 'LEARN_MORE', 'SIGN_UP', 'SUBSCRIBE']);
const STANDARD_QUESTIONS: Readonly<Record<string, string>> = {
  full_name: 'FULL_NAME',
  email: 'EMAIL',
  phone_number: 'PHONE',
  first_name: 'FIRST_NAME',
  last_name: 'LAST_NAME',
  city: 'CITY',
  company_name: 'COMPANY_NAME',
};

const SPECIAL: Readonly<Record<string, string>> = { housing: 'HOUSING', employment: 'EMPLOYMENT', credit: 'FINANCIAL_PRODUCTS_SERVICES' };

const POSITIONS: Readonly<Record<string, { facebook: string; instagram?: string }>> = {
  feed: { facebook: 'feed', instagram: 'stream' },
  'facebook-feed': { facebook: 'feed' },
  stories: { facebook: 'story', instagram: 'story' },
  reels: { facebook: 'facebook_reels', instagram: 'reels' },
};

const GEO_KEYS: Readonly<Record<string, string>> = {
  country: 'countries',
  region: 'regions',
  city: 'cities',
  zip: 'zips',
  geo_market: 'geo_markets',
  electoral_district: 'electoral_districts',
  neighborhood: 'neighborhoods',
  subcity: 'subcities',
  subneighborhood: 'subneighborhoods',
  metro_area: 'metro_areas',
  small_geo_area: 'small_geo_areas',
  medium_geo_area: 'medium_geo_areas',
  large_geo_area: 'large_geo_areas',
};
const SEARCHED_PLACES = ['country', 'region', 'city', 'zip', 'geo_market', 'neighborhood', 'subcity'];
const NOT_FOR_SPECIAL = new Set(['zip', 'subcity', 'neighborhood', 'subneighborhood', 'metro_area', 'small_geo_area', 'electoral_district']);
const SPECIAL_RADIUS_MILES = 15;

const SOURCE_DAYS = { website: 180, page: 730, 'lead-form': 90 } as const;
const TEXT_OPTIONS = 5;
const LEAD_LINK = 'https://fb.me/';

const RULES: AdRules = {
  placements: ['feed'],
  objectives: Object.keys(OBJECTIVES),
  leadObjectives: ['leads'],
  maxHeadline: 255,
  maxText: 2000,
  minDailyBudgetMicros: 1_000_000,
  minAudience: 0,
  targeting: ['countries', 'places', 'age', 'genders', 'languages', 'interests'],
  needsCountries: true,
  headlines: { min: 1, max: TEXT_OPTIONS },
  texts: { min: 1, max: TEXT_OPTIONS },
  needsLink: true,
  callsToAction: CALLS_TO_ACTION,
  budgetLevels: ['campaign', 'ad-set'],
  specialAdCategories: Object.keys(SPECIAL),
  conversionLocations: ['website', 'instant-form'],
  placementChoices: Object.keys(POSITIONS),
  descriptions: { min: 0, max: TEXT_OPTIONS, maxLength: 255 },
  carousel: { min: 2, max: 10 },
  instagram: true,
};

function refuse(reason: string): never {
  throw new Trouble('refused', reason);
}

const WHOLE_UNITS = new Set(['CLP', 'COP', 'CRC', 'HUF', 'ISK', 'IDR', 'JPY', 'KRW', 'PYG', 'TWD', 'VND']);

const microsPerUnit = (currency: string): number => (WHOLE_UNITS.has(currency.toUpperCase()) ? 1_000_000 : 10_000);
const toMinor = (micros: number, currency: string): number => Math.round(micros / microsPerUnit(currency));
const fromMinor = (minor: number, currency: string): number => Math.round(minor * microsPerUnit(currency));

function decimalMicros(value: unknown): number {
  const text = typeof value === 'number' ? String(value) : (str(value) ?? '0');
  const match = /^(-?)(\d*)(?:\.(\d*))?$/.exec(text.trim());
  if (!match) {
    const n = Number(text);
    return Number.isFinite(n) ? Math.round(n * 1_000_000) : 0;
  }
  const whole = Number(match[2] === '' ? '0' : match[2]);
  const fraction = Number(((match[3] ?? '') + '000000').slice(0, 6));
  return (match[1] === '-' ? -1 : 1) * (whole * 1_000_000 + fraction);
}

function iso(value: unknown): string | null {
  const text = str(value);
  if (text === undefined || !/^\d{4}-\d{2}-\d{2}/.test(text)) return null;
  const at = Date.parse(text.replace(/([+-]\d{2})(\d{2})$/, '$1:$2'));
  return Number.isFinite(at) ? new Date(at).toISOString() : null;
}

function dayIn(timeZone: string, at: number): string {
  try {
    return new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(at);
  } catch {
    return new Date(at).toISOString().slice(0, 10);
  }
}

const addDays = (day: string, n: number): string => new Date(Date.parse(`${day}T00:00:00Z`) + n * DAY_MS).toISOString().slice(0, 10);

type Item = Record<string, unknown>;
const items = (value: unknown): Item[] => (Array.isArray(value) ? value.map(obj) : []);

function keyOf(item: Item): string | null {
  const labels = Array.isArray(item['adlabels']) ? items(item['adlabels']) : items(obj(item['adlabels'])['data']);
  for (const l of labels) {
    const name = str(l['name']);
    if (name !== undefined && name.startsWith(KEY_LABEL) && name.length > KEY_LABEL.length) return name.slice(KEY_LABEL.length);
  }
  return null;
}

const labelsOf = (key: string): string => JSON.stringify([{ name: `${KEY_LABEL}${key}` }]);

function mayHaveMade(error: unknown): boolean {
  if (error instanceof Unreached) return !error.before;
  if (!(error instanceof Trouble) || error.kind !== 'unavailable') return false;
  const code = Number((error.code ?? '').split('/')[0]);
  return !(THROTTLED.has(code) || (code >= 80000 && code <= 80014));
}

class MaybeMade extends Error {
  override readonly name = 'MaybeMade';
  readonly step: AdStep;
  constructor(step: AdStep, message: string) {
    super(message);
    this.step = step;
  }
}

export function creativeName(name: string, key: string): string {
  return `${cut(name, 55)} (mados ${key})`;
}

function idempotencyKey(level: string, key: string, sent: Readonly<Record<string, string>>): string {
  const digest = createHash('sha256')
    .update(JSON.stringify(Object.keys(sent).sort().map((k) => [k, sent[k]])))
    .digest('hex')
    .slice(0, 16);
  return `${level}_${key.replace(/[^A-Za-z0-9_-]/g, '_').slice(0, 100)}_${digest}`;
}

function budgetOf(item: Item, currency: string): AdBudget | null {
  const daily = num(item['daily_budget']) ?? 0;
  const lifetime = num(item['lifetime_budget']) ?? 0;
  if (daily > 0) return { kind: 'daily', amountMicros: fromMinor(daily, currency), currency };
  if (lifetime > 0) return { kind: 'lifetime', amountMicros: fromMinor(lifetime, currency), currency };
  return null;
}

function reviewReason(item: Item): string | null {
  const feedback = obj(item['ad_review_feedback']);
  const said = new Set<string>();
  const collect = (value: unknown, depth: number): void => {
    if (typeof value === 'string' && value.trim() !== '') said.add(value.trim());
    else if (depth < 3 && typeof value === 'object' && value !== null) for (const v of Object.values(value)) collect(v, depth + 1);
  };
  collect(feedback['global'], 0);
  collect(feedback['placement_specific'], 0);
  return said.size === 0 ? null : [...said].join(' ');
}

function deliveryOf(item: Item): { status: AdDelivery; reason: string | null } {
  const status = str(item['effective_status']) ?? str(item['status']) ?? '';
  switch (status) {
    case 'ACTIVE':
      return { status: 'active', reason: null };
    case 'PAUSED':
      return { status: 'paused', reason: null };
    case 'CAMPAIGN_PAUSED':
      return { status: 'paused', reason: 'Its Ad campaign is paused.' };
    case 'ADSET_PAUSED':
      return { status: 'paused', reason: 'Its Ad set is paused.' };
    case 'PENDING_REVIEW':
    case 'IN_PROCESS':
    case 'PREAPPROVED':
      return { status: 'in-review', reason: null };
    case 'DISAPPROVED':
      return { status: 'rejected', reason: reviewReason(item) ?? `${LABEL} rejected the ad and gave no reason.` };
    case 'ARCHIVED':
    case 'DELETED':
      return { status: 'ended', reason: null };
    case 'PENDING_BILLING_INFO':
      return { status: 'paused', reason: `${LABEL} holds it until the ad account has a way to pay.` };
    case 'WITH_ISSUES': {
      const issue = items(item['issues_info'])[0];
      const said = issue === undefined ? undefined : (str(issue['error_message']) ?? str(issue['error_summary']));
      return { status: 'paused', reason: said ?? `${LABEL} reports a problem that keeps it from running; Ads Manager says which.` };
    }
    default:
      return { status: 'paused', reason: status === '' ? null : `${LABEL} reports it as ${status.toLowerCase().replace(/_/g, ' ')}.` };
  }
}

function actionCount(row: Item, type: string): number {
  let total = 0;
  for (const a of items(row['actions'])) if (a['action_type'] === type) total += num(a['value']) ?? 0;
  return total;
}

function questionsOf(questions: readonly string[]): Item[] {
  const used = new Set<string>();
  return questions.map((q) => {
    const type = STANDARD_QUESTIONS[q.trim().toLowerCase()];
    if (type !== undefined) return { type };
    const base = q.trim().toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 60) || 'question';
    let key = base;
    for (let n = 2; used.has(key); n++) key = `${base}_${n}`;
    used.add(key);
    return { type: 'CUSTOM', key, label: cut(q.trim(), 200) };
  });
}

const rowsOf = (people: readonly HashedPerson[]): string[][] => people.filter((p) => p.emailSha256 !== null || p.phoneSha256 !== null).map((p) => [p.emailSha256 ?? '', p.phoneSha256 ?? '']);

function idOf(ref: string): string {
  if (!/^[A-Za-z0-9_]{1,64}$/.test(ref)) throw new Trouble('refused', `${LABEL} has no object named like that.`);
  return ref;
}

const actOf = (accountRef: string): string => `/${idOf(accountRef.startsWith('act_') ? accountRef : `act_${accountRef}`)}`;

function numberOf(ref: TargetRef, what: string): string {
  const id = ref.ref.trim();
  if (!/^\d{1,30}$/.test(id)) refuse(`"${ref.name || ref.ref}" is not ${what} ${LABEL} targets; find it with the targeting search.`);
  return id;
}

function placeOf(place: TargetRef & { kind?: string }): { type: string; field: string; country: string; key: string } {
  const m = /^([a-z_]+):([A-Z]{2})?:(.+)$/.exec(place.ref.trim());
  const type = m?.[1] ?? place.kind;
  const key = m?.[3] ?? place.ref.trim();
  const field = type === undefined ? undefined : GEO_KEYS[type];
  if (type === undefined || field === undefined || key === '') return refuse(`"${place.name || place.ref}" is not a place ${LABEL} targets; find places with the targeting search.`);
  return { type, field, country: m?.[2] ?? '', key };
}

function targetingFor(spec: AdSpec, special: readonly string[]): Record<string, unknown> {
  const t: AdTargeting = spec.targeting ?? {};
  const restricted = special.length > 0;
  const named = 'An Ad campaign of a special ad category (housing, employment, credit)';
  const countries = [...(t.countries ?? [])];
  const reached = new Map<string, unknown[]>();
  const left = new Map<string, unknown[]>();
  const add = (into: Map<string, unknown[]>, field: string, value: unknown) => into.set(field, [...(into.get(field) ?? []), value]);
  const narrowed = new Set<string>();
  for (const p of t.places ?? []) {
    const { type, field, country, key } = placeOf(p);
    if (restricted && p.exclude === true) refuse(`${named} cannot leave places out at ${LABEL}; take "${p.name}" off.`);
    if (restricted && NOT_FOR_SPECIAL.has(type)) refuse(`${named} cannot target postcodes or areas smaller than a city at ${LABEL}; take "${p.name}" off, or pick its city or region.`);
    if (type === 'country') {
      if (p.exclude === true) add(left, field, key.toUpperCase());
      else countries.push(key.toUpperCase());
      continue;
    }
    const value = type === 'city' && restricted ? { key, radius: SPECIAL_RADIUS_MILES, distance_unit: 'mile' } : { key };
    if (p.exclude === true) add(left, field, value);
    else {
      add(reached, field, value);
      if (country !== '') narrowed.add(country);
    }
  }
  const wide = [...new Set(countries.filter((c) => !narrowed.has(c.toUpperCase())))];
  const geo: Record<string, unknown> = { ...(wide.length === 0 && reached.size > 0 ? {} : { countries: wide }), ...Object.fromEntries(reached) };
  const genders = t.genders ?? [];
  const one = genders.includes('male') === genders.includes('female') ? null : genders.includes('male') ? 1 : 2;
  if (restricted && one !== null) refuse(`${named} reaches every gender at ${LABEL}; take the gender off.`);
  if (restricted && ((t.ageMin !== undefined && t.ageMin !== 18) || (t.ageMax !== undefined && t.ageMax !== 65))) refuse(`${named} reaches everyone from 18 to 65 and older at ${LABEL}; take the ages off.`);
  const locales = (t.languages ?? []).map((l) => Number(numberOf(l, 'a language')));
  const interests = (t.interests ?? []).map((i) => ({ id: numberOf(i, 'an interest'), name: i.name }));
  const placements = spec.placements === null || spec.placements === undefined || spec.placements.length === 0 ? null : spec.placements.map((p) => POSITIONS[p] ?? refuse(`${LABEL} takes the placements ${Object.keys(POSITIONS).join(', ')}.`));
  const instagram = [...new Set(placements?.flatMap(p => p.instagram === undefined ? [] : [p.instagram]))];
  const narrows = restricted || t.ageMin !== undefined || t.ageMax !== undefined || one !== null || interests.length > 0 || spec.audienceRef !== null;
  return {
    geo_locations: geo,
    ...(left.size === 0 ? {} : { excluded_geo_locations: Object.fromEntries(left) }),
    ...(one === null ? {} : { genders: [one] }),
    ...(t.ageMin === undefined ? {} : { age_min: t.ageMin }),
    ...(t.ageMax === undefined ? {} : { age_max: t.ageMax }),
    ...(locales.length === 0 ? {} : { locales }),
    ...(interests.length === 0 ? {} : { flexible_spec: [{ interests }] }),
    ...(spec.audienceRef === null ? {} : { custom_audiences: [{ id: spec.audienceRef }] }),
    ...(placements === null ? {} : {
      publisher_platforms: instagram.length ? ['facebook', 'instagram'] : ['facebook'],
      facebook_positions: [...new Set(placements.map((p) => p.facebook))],
      ...(instagram.length ? { instagram_positions: instagram } : {}),
    }),
    targeting_automation: { advantage_audience: narrows ? 0 : 1 },
  };
}

function wordsOf(creative: AdCreative): { headlines: string[]; texts: string[]; descriptions: string[] } {
  const clean = (list: readonly string[]) => list.map((t) => t.trim()).filter((t) => t !== '');
  return { headlines: clean([creative.headline, ...(creative.moreHeadlines ?? [])]), texts: clean([creative.text, ...(creative.moreTexts ?? [])]), descriptions: clean(creative.descriptions ?? []) };
}

function hasOptions(creative: AdCreative): boolean {
  const w = wordsOf(creative);
  return w.headlines.length > 1 || w.texts.length > 1 || w.descriptions.length > 1;
}

function checkShape(creative: AdCreative, lead: boolean, dynamic: boolean | null): void {
  const options = hasOptions(creative);
  const carousel = (creative.cards ?? []).length > 0;
  if (carousel && (options || wordsOf(creative).descriptions.length > 0)) refuse(`A carousel at ${LABEL} takes one text: each card holds its own headline and description. Take the other headlines, texts and descriptions off.`);
  if (lead && options) refuse(`An instant-form ad at ${LABEL} takes one headline, one text and one description here; take the others off.`);
  if (dynamic === true && (carousel || lead)) refuse(`This Ad set at ${LABEL} runs text options (dynamic creative), which take one picture and a website link: put a carousel or an instant-form ad in another Ad set.`);
  if (dynamic === false && options) refuse(`This Ad set at ${LABEL} was made for ads of one headline and one text: put an ad with several in an Ad set of its own.`);
}

function formRefOf(story: Record<string, unknown>): string | null {
  const data = obj(story['link_data']);
  const direct = str(obj(obj(data['call_to_action'])['value'])['lead_gen_form_id']);
  if (direct !== undefined) return direct;
  for (const card of items(data['child_attachments'])) {
    const id = str(obj(obj(card['call_to_action'])['value'])['lead_gen_form_id']);
    if (id !== undefined) return id;
  }
  return null;
}

interface Kept {
  link: string | undefined;
  image: Record<string, string>;
}

const NOTHING_KEPT: Kept = { link: undefined, image: {} };

function keptOf(creative: Record<string, unknown>): Kept {
  const data = obj(obj(creative['object_story_spec'])['link_data']);
  const feed = obj(creative['asset_feed_spec']);
  const firstImage = obj(items(feed['images'])[0]);
  const hash = str(data['image_hash']) ?? str(firstImage['hash']);
  const picture = str(data['picture']) ?? str(firstImage['url']);
  return { link: str(data['link']) ?? str(obj(items(feed['link_urls'])[0])['website_url']), image: hash !== undefined ? { image_hash: hash } : picture !== undefined ? { picture } : {} };
}

function thankYouOf(thanks: NonNullable<AdLeadForm['thankYou']>, link: string): Record<string, unknown> {
  const to = thanks.link?.trim() ?? '';
  const shown = { title: cut(thanks.headline, 60), body: thanks.description, button_text: cut(thanks.buttonText, 60) };
  if (thanks.callToAction === 'call-business') return { ...shown, button_type: 'CALL_BUSINESS', business_phone_number: to === '' ? refuse(`The lead form's thank-you screen calls the business: give the phone number to call.`) : to };
  return { ...shown, button_type: thanks.callToAction === 'download' ? 'DOWNLOAD' : 'VIEW_WEBSITE', website_url: to === '' ? link : to };
}

export interface MetaAdsApp extends AppCredentials {
  sharedMessagingApp?: boolean;
  configId?: string;
  createPaused?: boolean;
}

interface Ask {
  method: 'GET' | 'POST' | 'DELETE';
  path: string;
  token?: string;
  query?: Readonly<Record<string, string>>;
  form?: Readonly<Record<string, string>>;
  headers?: Readonly<Record<string, string>>;
  timeoutMs?: number;
  maxBytes?: number;
}

interface Options {
  timeoutMs?: number;
  maxBytes?: number;
  headers?: Readonly<Record<string, string>>;
}

export function metaAds(app: MetaAdsApp, deps: Pick<AdapterDeps, 'network' | 'keeper' | 'signIn' | 'now'>, options: { version?: string; onError?: (error: unknown) => void } = {}): AdNetwork {
  const { keeper, signIn, now } = deps;
  const version = options.version ?? 'v27.0';
  const graph = `https://graph.facebook.com/${version}`;
  const http = callerFor(deps.network, ['graph.facebook.com']);
  const status = app.createPaused === true ? 'PAUSED' : 'ACTIVE';
  const pixels = new Map<string, { id: string | null; at: number }>();
  const formPages = new Map<string, string | null>();
  const wordings = new Map<string, string | null>();

  function regainSeconds(answer: Answer): number | undefined {
    const header = answer.headers.get('x-business-use-case-usage');
    if (header === undefined) return undefined;
    try {
      let minutes = 0;
      for (const entries of Object.values(obj(JSON.parse(header) as unknown))) {
        for (const e of items(entries)) minutes = Math.max(minutes, num(e['estimated_time_to_regain_access']) ?? 0);
      }
      return minutes > 0 ? minutes * 60 : undefined;
    } catch {
      return undefined;
    }
  }

  function failure(answer: Answer, what: string): Trouble {
    const e = obj(obj(answer.json())['error']);
    const code = num(e['code']);
    const sub = num(e['error_subcode']);
    const said = str(e['error_user_msg']) ?? str(e['message']) ?? `answered ${answer.status}`;
    const extra = { code: code === undefined ? String(answer.status) : sub === undefined ? String(code) : `${code}/${sub}`, retryAfterSeconds: retryAfter(answer) ?? regainSeconds(answer) };
    const trace = str(e['fbtrace_id']);
    const named = `Meta ${extra.code}${trace === undefined ? '' : `, trace ${trace}`}`;
    if (code === 31 && sub === 3858385) return new Trouble('refused', `${LABEL} refused ${what}: Meta is refusing new and changed ads from the Facebook profile that connected this ad account. Retrying will not help; Meta's business support can say why and when it ends, given this code and trace (${named}).`, extra);
    if (code === 190 || code === 102 || (sub !== undefined && REVOKED_SUBCODES.has(sub))) return new Trouble('revoked', `${LABEL} no longer accepts this sign-in (${said}). Connect the ad account again.`, extra);
    if (code !== undefined && (THROTTLED.has(code) || (code >= 80000 && code <= 80014))) return new Trouble('unavailable', `${LABEL} is holding our calls for now (${said}); try again later.`, { ...extra, retryAfterSeconds: extra.retryAfterSeconds ?? 300 });
    if (code === 1 || code === 2 || e['is_transient'] === true) return new Trouble('unavailable', `${LABEL} failed on its side: ${said}`, { ...extra, retryAfterSeconds: extra.retryAfterSeconds ?? 60 });
    if (code === 100 && sub === 33) return new Trouble('gone', `${LABEL} has no such object any more (${what}).`, extra);
    if (code === undefined) return new Trouble(kindOfStatus(answer.status), `${LABEL} refused ${what}: ${said}`, extra);
    return new Trouble('refused', `${LABEL} refused ${what}: ${said} (${named})`, extra);
  }

  const proof = (token: string): string => createHmac('sha256', app.clientSecret).update(token, 'utf8').digest('hex');

  async function call(ask: Ask, what: string): Promise<Item> {
    const params = new URLSearchParams(ask.query ?? {});
    if (ask.token !== undefined) params.set('appsecret_proof', proof(ask.token));
    const query = params.toString();
    const headers: Record<string, string> = { ...(ask.headers ?? {}) };
    if (ask.token !== undefined) headers['authorization'] = `Bearer ${ask.token}`;
    const answer = await http({
      method: ask.method,
      url: `${graph}${ask.path}${query === '' ? '' : `?${query}`}`,
      headers,
      ...(ask.form === undefined ? {} : { form: ask.form }),
      timeoutMs: ask.timeoutMs ?? 30_000,
      ...(ask.maxBytes === undefined ? {} : { maxBytes: ask.maxBytes }),
    });
    const body = obj(answer.json());
    if (answer.status >= 200 && answer.status < 300 && body['error'] === undefined) return body;
    throw failure(answer, what);
  }

  const get = (path: string, token: string, query: Readonly<Record<string, string>>, what: string, more: Options = {}) => call({ method: 'GET', path, token, query, ...more }, what);
  const post = (path: string, token: string, form: Readonly<Record<string, string>>, what: string, more: Options = {}) => call({ method: 'POST', path, token, form, ...more }, what);
  const bare = (path: string, query: Readonly<Record<string, string>>, what: string) => call({ method: 'GET', path, query }, what);

  async function all(path: string, token: string, query: Readonly<Record<string, string>>, what: string, more: { size?: number; complete?: boolean; maxBytes?: number } = {}): Promise<Item[]> {
    const out: Item[] = [];
    let after: string | null = null;
    for (let page = 0; page < MAX_PAGES; page++) {
      const got: Item = await get(path, token, { ...query, limit: String(more.size ?? 100), ...(after === null ? {} : { after }) }, what, { timeoutMs: 60_000, maxBytes: more.maxBytes ?? BIG });
      for (const item of items(got['data'])) out.push(item);
      after = graphNext(got);
      if (after === null) return out;
    }
    if (more.complete === false) return out;
    throw new Trouble('unavailable', `${LABEL} holds more than one read takes (${what}); it is read again later.`);
  }

  async function create(path: string, token: string, form: Readonly<Record<string, string>>, level: string, key: string, what: string, step: AdStep): Promise<string> {
    let made: Item;
    try {
      made = await post(path, token, form, what, { headers: { 'X-Client-Idempotent-Key': idempotencyKey(level, key, form) } });
    } catch (error) {
      if (mayHaveMade(error)) throw new MaybeMade(step, `${LABEL} may have finished ${what}, but its answer was lost (${error instanceof Error ? error.message : String(error)}).`);
      throw error;
    }
    const id = str(made['id']);
    if (id === undefined) throw new MaybeMade(step, `${LABEL} answered ${what} without an id.`);
    return id;
  }

  async function creativeNamed(act: string, token: string, name: string): Promise<string | null> {
    for (const c of await all(`${act}/adcreatives`, token, { fields: 'id,name' }, 'reading the ad creatives')) {
      const id = str(c['id']);
      if (id !== undefined && c['name'] === name) return id;
    }
    return null;
  }

  const policy: RefreshPolicy = {
    label: LABEL,
    app: fingerprint(app.clientId),
    due: (tokens, at) => tokens.expiresAt !== null && tokens.expiresAt <= at,
    refresh: () => Promise.reject(new Trouble('revoked', `${LABEL}'s sign-in ran out (it lasts about 60 days and cannot be renewed). Connect the ad account again.`)),
  };

  async function tokensOf(reference: string): Promise<Tokens> {
    const got = await keeper.tokens(reference, policy);
    if (got === 'refreshing') throw new Trouble('unavailable', 'The sign-in is being renewed.');
    return got.tokens;
  }

  async function tokenRead(token: string): Promise<{ systemUser: boolean; type: string; expiresAt: number | null; scopes: string[] } | null> {
    const appToken = `${app.clientId}|${app.clientSecret}`;
    let got: Item | null = null;
    for (const ask of [() => get('/debug_token', appToken, { input_token: token }, 'reading the sign-in'), () => bare('/debug_token', { input_token: token, access_token: appToken }, 'reading the sign-in')]) {
      try {
        got = await ask();
        break;
      } catch (error) {
        if (!(error instanceof Trouble) || (error.kind !== 'refused' && error.kind !== 'gone')) throw error;
      }
    }
    if (got === null) return null;
    const data = obj(got['data']);
    const at = num(data['expires_at']);
    const type = str(data['type']) ?? '';
    const scopes = new Set<string>();
    for (const s of Array.isArray(data['scopes']) ? data['scopes'] : []) if (typeof s === 'string') scopes.add(s);
    for (const g of items(data['granular_scopes'])) {
      const scope = str(g['scope']);
      if (scope !== undefined) scopes.add(scope);
    }
    return {
      systemUser: /SYSTEM/.test(type.toUpperCase()),
      type,
      expiresAt: at === undefined || at === 0 ? null : at * 1000,
      scopes: [...scopes],
    };
  }

  async function clientBusinessOf(token: string): Promise<string | null> {
    try {
      return str((await get('/me', token, { fields: 'id,client_business_id' }, 'reading whose key it is'))['client_business_id']) ?? null;
    } catch (error) {
      if (error instanceof Trouble && (error.kind === 'refused' || error.kind === 'gone')) return null;
      throw error;
    }
  }

  const pageTokenOf = (tokens: Tokens, page: string): string | undefined => tokens.extra?.[`page:${page}`];
  const firstPage = (tokens: Tokens): string | null => {
    const key = Object.keys(tokens.extra ?? {}).find((k) => k.startsWith('page:'));
    return key === undefined ? null : key.slice('page:'.length);
  };

  async function pagesOf(user: string): Promise<{ id: string; name: string; token: string }[]> {
    const out = new Map<string, { id: string; name: string; token: string }>();
    for (const p of await all('/me/accounts', user, { fields: 'id,name,access_token,tasks' }, 'reading the Pages shared', { complete: false })) {
      const id = str(p['id']);
      const token = str(p['access_token']);
      const tasks = Array.isArray(p['tasks']) ? p['tasks'].filter((t): t is string => typeof t === 'string') : null;
      if (id === undefined || token === undefined || (tasks !== null && !tasks.includes('ADVERTISE') && !tasks.includes('MANAGE'))) continue;
      out.set(id, { id, name: str(p['name']) ?? id, token });
    }
    return [...out.values()];
  }

  async function tasksOn(user: string, ref: string): Promise<readonly string[] | null> {
    try {
      const tasks = (await get(actOf(ref), user, { fields: 'user_tasks' }, "reading the key's tasks on the ad account"))['user_tasks'];
      return Array.isArray(tasks) ? tasks.filter((t): t is string => typeof t === 'string') : null;
    } catch (error) {
      if (error instanceof Trouble && (error.kind === 'refused' || error.kind === 'gone')) return null;
      throw error;
    }
  }

  async function adAccountRead(user: string, number: string): Promise<{ ref: string; name: string; currency: string; timeZone: string } | null> {
    try {
      const a = await get(`/act_${number}`, user, { fields: 'id,account_id,name,currency,timezone_name,account_status' }, 'reading the ad account');
      const currency = str(a['currency']);
      if (currency === undefined || num(a['account_status']) === 101) return null;
      const ref = `act_${number}`;
      return { ref, name: str(a['name']) ?? ref, currency, timeZone: str(a['timezone_name']) ?? 'UTC' };
    } catch (error) {
      if (error instanceof Trouble && (error.kind === 'refused' || error.kind === 'gone')) return null;
      throw error;
    }
  }

  async function adPagesOf(user: string, accountRef: string): Promise<{ id: string; name: string; token: string }[]> {
    const out: { id: string; name: string; token: string }[] = [];
    try {
      for (const p of await all(`/${actOf(accountRef)}/promote_pages`, user, { fields: 'id,name,access_token' }, "reading the ad account's Pages", { complete: false })) {
        const id = str(p['id']);
        if (id !== undefined) out.push({ id, name: str(p['name']) ?? id, token: str(p['access_token']) ?? '' });
      }
    } catch (error) {
      if (!(error instanceof Trouble) || (error.kind !== 'refused' && error.kind !== 'gone')) throw error;
    }
    return out;
  }

  async function adAccountsOf(user: string): Promise<{ ref: string; name: string; currency: string; timeZone: string }[]> {
    const fields = 'id,account_id,name,currency,timezone_name,account_status';
    const found = new Map<string, { ref: string; name: string; currency: string; timeZone: string }>();
    const take = (list: readonly Item[]) => {
      for (const a of list) {
        const number = str(a['account_id']);
        const id = str(a['id']) ?? (number === undefined ? undefined : `act_${number}`);
        const currency = str(a['currency']);
        if (id === undefined || currency === undefined || num(a['account_status']) === 101) continue;
        const ref = id.startsWith('act_') ? id : `act_${id}`;
        found.set(ref, { ref, name: str(a['name']) ?? ref, currency, timeZone: str(a['timezone_name']) ?? 'UTC' });
      }
    };
    try {
      take(await all('/me/adaccounts', user, { fields }, 'listing the ad accounts', { complete: false }));
    } catch (error) {
      if (!(error instanceof Trouble) || (error.kind !== 'refused' && error.kind !== 'gone')) throw error;
      for (const b of await all('/me/businesses', user, { fields: 'id' }, 'listing the businesses', { complete: false })) {
        const id = str(b['id']);
        if (id === undefined) continue;
        for (const edge of ['owned_ad_accounts', 'client_ad_accounts']) {
          try {
            take(await all(`/${idOf(id)}/${edge}`, user, { fields }, "listing a business's ad accounts", { complete: false }));
          } catch (inner) {
            if (!(inner instanceof Trouble) || inner.kind !== 'refused') throw inner;
          }
        }
      }
    }
    return [...found.values()];
  }

  async function leadFormOf(page: string, pageToken: string, spec: AdSpec, form: AdLeadForm, link: string): Promise<string> {
    const greeting = form.greeting ?? null;
    const privacy = form.privacyPolicy ?? null;
    const thanks = form.thankYou ?? null;
    const more = form.formType === 'higher-intent' || greeting !== null || privacy !== null || thanks !== null ? [form.formType ?? null, greeting, privacy, thanks] : [];
    const digest = createHash('sha256')
      .update(JSON.stringify([form.questions, form.consentWording, link, ...more]))
      .digest('hex')
      .slice(0, 6);
    const name = `${cut(form.name.trim() || 'Lead form', 90)} (${spec.key.replace(/[^A-Za-z0-9]/g, '').slice(-8)}-${digest})`;
    try {
      for (const f of await all(`/${idOf(page)}/leadgen_forms`, pageToken, { fields: 'id,name,status' }, "reading the Page's lead forms", { complete: false, size: 100 })) {
        const id = str(f['id']);
        if (id !== undefined && f['name'] === name && f['status'] !== 'ARCHIVED' && f['status'] !== 'DELETED') {
          formPages.set(id, page);
          return id;
        }
      }
    } catch (error) {
      if (!(error instanceof Trouble) || error.kind !== 'refused') throw error;
    }
    const wording = form.consentWording?.trim() ?? '';
    const thankYou = thanks === null ? null : thankYouOf(thanks, link);
    const site = thankYou === null ? undefined : str(thankYou['website_url']);
    const greetingText = greeting?.description.trim() ?? '';
    const made = await post(
      `/${idOf(page)}/leadgen_forms`,
      pageToken,
      {
        name,
        questions: JSON.stringify(questionsOf(form.questions)),
        privacy_policy: JSON.stringify({ url: privacy?.url ?? link, link_text: cut(privacy?.linkText?.trim() || 'Privacy policy', 70) }),
        follow_up_action_url: site ?? link,
        ...(wording === '' ? {} : { custom_disclaimer: JSON.stringify({ checkboxes: [{ key: CONSENT_KEY, text: wording, is_required: false, is_checked_by_default: false }] }) }),
        ...(form.formType === 'higher-intent' ? { is_optimized_for_quality: 'true' } : {}),
        ...(greeting === null ? {} : { context_card: JSON.stringify({ title: cut(greeting.headline, 60), style: 'PARAGRAPH_STYLE', ...(greetingText === '' ? {} : { content: [greetingText] }) }) }),
        ...(thankYou === null ? {} : { thank_you_page: JSON.stringify(thankYou) }),
      },
      'making the lead form',
    );
    const id = str(made['id']);
    if (id === undefined) throw new Trouble('unavailable', `${LABEL} answered the lead form without an id.`);
    formPages.set(id, page);
    return id;
  }

  function creativeBody(creative: AdCreative, cta: string, formRef: string | null, page: string, instagram: string | null, options: boolean, keep: Kept = NOTHING_KEPT): Record<string, string> {
    const link = str(creative.link) ?? keep.link ?? '';
    const picture = str(creative.mediaUrl);
    const image: Record<string, string> = picture !== undefined ? { picture } : keep.image;
    const who = { page_id: page, ...(instagram === null ? {} : { instagram_user_id: instagram }) };
    const words = wordsOf(creative);
    if (options) {
      const hash = image['image_hash'];
      const url = image['picture'];
      return {
        object_story_spec: JSON.stringify(who),
        asset_feed_spec: JSON.stringify({
          ...(hash !== undefined ? { images: [{ hash }] } : url !== undefined ? { images: [{ url }] } : {}),
          titles: words.headlines.map((text) => ({ text: cut(text, RULES.maxHeadline) })),
          bodies: words.texts.map((text) => ({ text: cut(text, RULES.maxText) })),
          ...(words.descriptions.length === 0 ? {} : { descriptions: words.descriptions.map((text) => ({ text: cut(text, 255) })) }),
          ad_formats: ['SINGLE_IMAGE'],
          link_urls: [{ website_url: link }],
          call_to_action_types: [cta],
        }),
      };
    }
    const button = (to: string) => ({ type: cta, value: formRef === null ? { link: to } : { lead_gen_form_id: formRef } });
    const cards = creative.cards ?? [];
    const data: Item =
      cards.length > 0
        ? {
            message: cut(creative.text, RULES.maxText),
            link: formRef === null ? link : LEAD_LINK,
            child_attachments: cards.map((card) => {
              const to = str(card.link) ?? link;
              const description = card.description?.trim() ?? '';
              return {
                link: formRef === null ? to : LEAD_LINK,
                name: cut(card.headline, RULES.maxHeadline),
                ...(description === '' ? {} : { description: cut(description, 255) }),
                ...(str(card.mediaUrl) === undefined ? {} : { picture: card.mediaUrl }),
                call_to_action: button(to),
              };
            }),
          }
        : {
            message: cut(creative.text, RULES.maxText),
            link: formRef === null ? link : LEAD_LINK,
            name: cut(creative.headline, RULES.maxHeadline),
            ...image,
            call_to_action: button(link),
            ...(words.descriptions[0] === undefined ? {} : { description: cut(words.descriptions[0], 255) }),
          };
    return { object_story_spec: JSON.stringify({ ...who, link_data: data }) };
  }

  async function sendBudget(user: string, campaignRef: string, adSetRef: string | null, budget: AdBudget): Promise<void> {
    const minor = toMinor(budget.amountMicros, budget.currency);
    if (minor < 1) throw new Trouble('refused', `${LABEL} takes a budget of at least one unit of the currency.`);
    const field = budget.kind === 'daily' ? 'daily_budget' : 'lifetime_budget';
    const campaign = await get(`/${idOf(campaignRef)}`, user, { fields: 'daily_budget,lifetime_budget' }, 'reading the Ad campaign');
    if (budgetOf(campaign, budget.currency) !== null) {
      await post(`/${idOf(campaignRef)}`, user, { [field]: String(minor) }, "changing the Ad campaign's budget");
      return;
    }
    if (adSetRef === null) throw new Trouble('refused', `This Ad campaign's budget is set on each of its Ad sets at ${LABEL}; change an Ad set's budget there.`);
    await post(`/${idOf(adSetRef)}`, user, { [field]: String(minor) }, "changing the Ad set's budget");
  }

  const endOf = (endsAt: string | null): string => (endsAt === null ? '0' : String(Math.floor(Date.parse(endsAt) / 1000)));

  async function levelItems(user: string, path: string, fields: string, from: number, updatedSince: boolean, what: string): Promise<Item[]> {
    const live = await all(path, user, { fields }, `reading ${what}`);
    let ended: Item[] = [];
    try {
      ended = await all(path, user, { fields, effective_status: JSON.stringify(['ARCHIVED', 'DELETED']), ...(updatedSince ? { updated_since: String(Math.floor(from / 1000)) } : {}) }, `reading ${what} that ended`, { complete: false });
    } catch (error) {
      if (!(error instanceof Trouble || error instanceof Unreached) || (error instanceof Trouble && error.kind === 'revoked')) throw error;
    }
    const byId = new Map<string, Item>();
    for (const item of live) {
      const id = str(item['id']);
      if (id !== undefined) byId.set(id, item);
    }
    for (const item of ended) {
      const id = str(item['id']);
      const at = Date.parse(iso(item['updated_time']) ?? '');
      if (id !== undefined && Number.isFinite(at) && at >= from) byId.set(id, item);
    }
    return [...byId.values()];
  }

  const insights = (user: string, act: string, since: string, until: string) =>
    all(
      `${act}/insights`,
      user,
      {
        level: 'ad',
        time_increment: '1',
        time_range: JSON.stringify({ since, until }),
        fields: 'ad_id,date_start,spend,impressions,clicks,inline_link_clicks,reach,actions',
        use_unified_attribution_setting: 'true',
      },
      "reading the ads' figures",
      { size: 500 },
    );

  async function figures(user: string, act: string, since: string, until: string, objectiveOfAd: (adId: string) => string): Promise<Map<string, AdDay[]>> {
    let rows: Item[];
    try {
      rows = await insights(user, act, since, until);
    } catch (error) {
      if (!(error instanceof Trouble || error instanceof Unreached) || (error instanceof Trouble && error.kind === 'revoked')) throw error;
      if (!(error instanceof Trouble) || error.code !== TOO_MUCH) return new Map();
      rows = [];
      try {
        for (let from = since; from <= until; from = addDays(from, 7)) {
          const to = addDays(from, 6) < until ? addDays(from, 6) : until;
          for (const row of await insights(user, act, from, to)) rows.push(row);
        }
      } catch (again) {
        if (!(again instanceof Trouble || again instanceof Unreached) || (again instanceof Trouble && again.kind === 'revoked')) throw again;
        return new Map();
      }
    }
    const out = new Map<string, AdDay[]>();
    for (const row of rows) {
      const adId = str(row['ad_id']);
      const day = str(row['date_start']);
      if (adId === undefined || day === undefined) continue;
      const leads = actionCount(row, 'lead');
      const conversions = actionCount(row, 'omni_purchase') + actionCount(row, 'omni_complete_registration') + actionCount(row, 'schedule_total');
      const linkClicks = num(row['inline_link_clicks']);
      const objective = objectiveOfAd(adId);
      const results =
        objective === 'traffic'
          ? (linkClicks ?? actionCount(row, 'link_click'))
          : objective === 'leads'
            ? leads
            : objective === 'awareness'
              ? (num(row['reach']) ?? 0)
              : objective === 'engagement'
                ? actionCount(row, 'post_engagement')
                : conversions;
      const list = out.get(adId) ?? [];
      list.push({ day, spendMicros: decimalMicros(row['spend']), impressions: num(row['impressions']) ?? 0, clicks: linkClicks ?? num(row['clicks']) ?? 0, results, leads, conversions });
      out.set(adId, list);
    }
    return out;
  }

  async function pixelOf(user: string, accountRef: string): Promise<string | null> {
    const known = pixels.get(accountRef);
    if (known !== undefined && now() - known.at < 60 * 60_000) return known.id;
    const got = await get(`${actOf(accountRef)}/adspixels`, user, { fields: 'id', limit: '1' }, "reading the ad account's datasets");
    const id = str(items(got['data'])[0]?.['id']) ?? null;
    if (id !== null) pixels.set(accountRef, { id, at: now() });
    return id;
  }

  async function upload(user: string, audience: string, edge: 'users' | 'usersreplace', rows: readonly string[][]): Promise<void> {
    const session = randomInt(1, 2 ** 47);
    let seq = 1;
    for (let i = 0; i < rows.length; i += BATCH, seq++) {
      await post(
        `/${idOf(audience)}/${edge}`,
        user,
        {
          payload: JSON.stringify({ schema: ['EMAIL', 'PHONE'], data: rows.slice(i, i + BATCH) }),
          session: JSON.stringify({ session_id: session, batch_seq: seq, last_batch_flag: i + BATCH >= rows.length, estimated_num_total: rows.length }),
        },
        'sending the audience',
        { timeoutMs: 120_000 },
      );
    }
  }

  async function wordingOf(token: string, formRef: string): Promise<string | null> {
    if (wordings.has(formRef)) return wordings.get(formRef) ?? null;
    let wording: string | null = null;
    try {
      const got = obj((await get(`/${idOf(formRef)}`, token, { fields: 'legal_content' }, "reading the lead form's consent"))['legal_content']);
      const disclaimer = obj(got['custom_disclaimer']);
      const box = items(disclaimer['checkboxes']).find((c) => c['key'] === CONSENT_KEY);
      wording = str(box?.['text']) ?? str(obj(disclaimer['body'])['text']) ?? null;
    } catch (error) {
      if (!(error instanceof Trouble) || (error.kind !== 'refused' && error.kind !== 'gone')) throw error;
    }
    wordings.set(formRef, wording);
    return wording;
  }

  async function decodeLead(id: string, formRef: string, l: Item, token: string): Promise<NetworkLead> {
    const given: Record<string, string> = {};
    for (const f of items(l['field_data'])) {
      const name = str(f['name']);
      if (name === undefined) continue;
      const values: unknown[] = Array.isArray(f['values']) ? f['values'] : [];
      given[name] = values.map((v) => (typeof v === 'string' ? v : typeof v === 'number' || typeof v === 'boolean' ? String(v) : '')).join(', ');
    }
    const box = items(l['custom_disclaimer_responses']).find((r) => r['checkbox_key'] === CONSENT_KEY);
    let consent: NetworkLead['consent'] = null;
    if (box !== undefined) {
      const wording = await wordingOf(token, formRef);
      const checked = box['is_checked'];
      if (wording !== null) consent = { wording, accepted: checked === true || checked === '1' || checked === 1 || checked === 'true' };
    }
    return { id, formRef, adRef: str(l['ad_id']) ?? null, at: iso(l['created_time']) ?? new Date(now()).toISOString(), answers: given, consent };
  }

  async function subscribePages(extra: Readonly<Record<string, string>> | undefined) {
    if (!extra?.['scope']?.split(',').includes('leads_retrieval')) return;
    for (const [key, token] of Object.entries(extra)) {
      if (!key.startsWith('page:')) continue;
      const page = idOf(key.slice(5));
      try {
        const now = await get(`/${page}/subscribed_apps`, token, {}, "reading the Page's app subscriptions");
        const ours = items(now['data']).find((a) => str(a['id']) === app.clientId);
        const had = Array.isArray(ours?.['subscribed_fields']) ? (ours['subscribed_fields'] as unknown[]).map(String) : [];
        if (had.includes('leadgen')) continue;
        await post(`/${page}/subscribed_apps`, token, { subscribed_fields: [...had, 'leadgen'].join(',') }, 'subscribing the Page to lead ads');
      } catch (error) {
        options.onError?.(error);
      }
    }
  }

  return {
    name: NAME,
    label: LABEL,
    signInUrl: `https://www.facebook.com/${version}/dialog/oauth`,
    closedToOutsideAgents: false,
    clickKinds: ['fbclid'],
    rules: { ...RULES, createsPaused: app.createPaused === true },
    signIn: {
      authorize(place, origin) {
        const state = signIn.state(place, NAME, origin);
        const query = new URLSearchParams({
          client_id: app.clientId,
          redirect_uri: signIn.redirectUri(NAME),
          response_type: 'code',
          state,
          ...(app.configId !== undefined && app.configId !== '' ? { config_id: app.configId } : { scope: SCOPES.join(',') }),
        });
        return `https://www.facebook.com/${version}/dialog/oauth?${query.toString()}`;
      },
      checkState: (state, place) => signIn.check(state, place, NAME),
    },

    async connect(code, context, accountId) {
      if (!context) return { ok: false, reason: `Connect ${LABEL} through its sign-in link.` };
      try {
        const exchanged = await bare('/oauth/access_token', { client_id: app.clientId, client_secret: app.clientSecret, redirect_uri: signIn.redirectUri(NAME), code }, 'the sign-in');
        const short = str(exchanged['access_token']);
        if (short === undefined) return { ok: false, reason: `${LABEL} handed back no token.` };
        const read = await tokenRead(short);
        const business = read?.systemUser === true ? null : await clientBusinessOf(short);
        const systemUser = read?.systemUser === true || business !== null;
        let user: string;
        let expiresAt: number | null;
        let granted: string[];
        if (systemUser) {
          user = short;
          expiresAt = read?.expiresAt ?? null;
          granted = read?.scopes ?? [];
          if (granted.length === 0) granted = (await all('/me/permissions', user, {}, 'reading what the sign-in granted', { complete: false })).filter((p) => p['status'] === undefined || p['status'] === 'granted').map((p) => str(p['permission']) ?? '');
        } else {
          const long = await bare('/oauth/access_token', { grant_type: 'fb_exchange_token', client_id: app.clientId, client_secret: app.clientSecret, fb_exchange_token: short }, 'the long-lived sign-in');
          const exchangedLong = str(long['access_token']);
          if (exchangedLong === undefined) return { ok: false, reason: `${LABEL} handed back no long-lived token.` };
          user = exchangedLong;
          const seconds = num(long['expires_in']);
          expiresAt = seconds === undefined ? null : now() + seconds * 1000;
          granted = (await all('/me/permissions', user, {}, 'reading what the sign-in granted', { complete: false })).filter((p) => p['status'] === 'granted').map((p) => str(p['permission']) ?? '');
        }
        const listsMaking = granted.includes('ads_management');
        const listsReading = granted.includes('ads_read');
        let probeNote = '';
        let reached = false;
        if (systemUser && !listsMaking && !listsReading) {
          try {
            reached = accountId !== undefined ? (await get(`/act_${accountId}`, user, { fields: 'id,account_status' }, 'reading the ad account'))['id'] !== undefined : (await adAccountsOf(user)).length > 0;
            if (reached) granted = [...granted, 'ads_read'];
            else probeNote = ' It lists no ad account.';
          } catch (error) {
            if (!(error instanceof Trouble) || (error.kind !== 'refused' && error.kind !== 'gone')) throw error;
            probeNote = ` Reading the ad account with it: ${error.message}`;
          }
        }
        const me = await get('/me', user, { fields: 'id' }, 'reading who signed in');
        const subject = str(me['id']);
        if (subject === undefined) return { ok: false, reason: `${LABEL} did not say who signed in.` };
        const pages = granted.includes('pages_show_list') ? await pagesOf(user) : [];
        if (!listsMaking && !listsReading && !reached) return { ok: false, reason: `the sign-in did not grant the right to manage ads (ads_management): Meta granted ${granted.filter((g) => g !== '').join(', ') || 'nothing'}, to ${systemUser ? "the business's own key" : read === null ? 'a key Meta would not describe' : `a ${read.type.toLowerCase() || 'person'}'s key`}. Sign in again and allow managing ads.${probeNote}` };
        let shared = await adAccountsOf(user);
        if (systemUser && accountId !== undefined && !shared.some((a) => a.ref === `act_${accountId}`)) {
          const named = await adAccountRead(user, accountId);
          if (named !== null) shared = [...shared, named];
          if (pages.length === 0 && named !== null && granted.includes('pages_manage_ads')) for (const p of await adPagesOf(user, named.ref)) pages.push(p);
        }
        const chosen = accountId === undefined ? shared : shared.filter((a) => a.ref === `act_${accountId}`);
        if (accountId !== undefined && chosen.length === 0) return { ok: false, reason: 'Facebook did not grant access to the requested ad account. Check the account ID and sign in again.' };
        if (chosen.length === 0) return { ok: false, reason: `The sign-in shared no ad account. Sign in again and choose the ad accounts to connect.` };
        const accounts: { ref: string; name: string; currency: string; timeZone: string; rights: string[] }[] = [];
        for (const a of chosen) {
          const tasks = listsReading && !listsMaking ? null : await tasksOn(user, a.ref);
          const advertises = tasks === null ? null : tasks.includes('ADVERTISE') || tasks.includes('MANAGE');
          const making = (listsReading && !listsMaking) || advertises === false ? [] : listsMaking && advertises === true ? ['ads'] : ['ads-unverified'];
          accounts.push({ ...a, rights: [...making, 'ads-read'] });
        }
        const rights = [
          ...(accounts.some((a) => a.rights.includes('ads')) ? ['ads'] : accounts.some((a) => a.rights.includes('ads-unverified')) ? ['ads-unverified'] : []),
          'ads-read',
          ...(granted.includes('leads_retrieval') ? ['leads'] : []),
        ];
        const extra: Record<string, string> = { scope: granted.join(','), ...(systemUser ? { kind: SYSTEM_USER } : {}) };
        for (const p of pages) if (p.token !== '') extra[`page:${p.id}`] = p.token;
        await subscribePages(extra);
        const shown = pages.map((p) => ({ ref: p.id, name: p.name }));
        const token = await keeper.keep(context.place, {
          network: NAME,
          subject,
          refs: accounts.map((a) => a.ref),
          tokens: { access: user, refresh: null, expiresAt, refreshExpiresAt: null, extra },
          app: fingerprint(app.clientId),
        });
        return { ok: true, accounts, pages: shown, token, rights };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async revoke(token) {
      await keeper.release(token, async (tokens) => {
        if (tokens.extra?.['kind'] === SYSTEM_USER) {
          for (const permission of ADS_ONLY) {
            try {
              await call({ method: 'DELETE', path: `/me/permissions/${permission}`, token: tokens.access, timeoutMs: 15_000 }, 'giving back the sign-in');
            } catch (error) {
              if (!(error instanceof Trouble) || (error.kind !== 'revoked' && error.kind !== 'refused' && error.kind !== 'gone')) throw error;
              if (error.kind === 'revoked') return;
            }
          }
          return;
        }
        for (const permission of ADS_ONLY) {
          try {
            await call({ method: 'DELETE', path: `/me/permissions/${permission}`, token: tokens.access, timeoutMs: 15_000 }, 'giving back the sign-in');
          } catch (error) {
            if (!(error instanceof Trouble) || error.kind !== 'revoked') throw error;
            return;
          }
        }
      });
    },

    async publish(token, accountRef, spec) {
      const made: AdMade = {};
      try {
        const tokens = await tokensOf(token);
        const user = tokens.access;
        const act = actOf(accountRef);
        const meant = OBJECTIVES[spec.objective];
        if (meant === undefined) return { ok: false, reason: `${LABEL} takes the objectives ${RULES.objectives.join(', ')}.` };
        const lead = RULES.leadObjectives.includes(spec.objective);
        const location = spec.conversionLocation ?? null;
        if (location === 'instant-form' && !lead) return { ok: false, reason: `At ${LABEL} an instant form goes only with the ${RULES.leadObjectives.join(' or ')} objective.` };
        if (location === 'website' && lead) return { ok: false, reason: `A ${LABEL} lead ad to a website needs the dataset (pixel) its leads are counted by, which is not sent with the ad here: send people to the instant form, or use the traffic objective for the website.` };
        if (location === 'website' && spec.objective !== 'traffic') return { ok: false, reason: `At ${LABEL} the website conversion location goes with the traffic objective here.` };
        if (location !== null && location !== 'website' && location !== 'instant-form') return { ok: false, reason: `${LABEL} takes the conversion locations ${(RULES.conversionLocations ?? []).join(', ')}.` };
        const creative = spec.creatives['feed'] ?? Object.values(spec.creatives)[0];
        if (creative === undefined) return { ok: false, reason: `The ad needs a creative for ${LABEL}.` };
        const link = creative.link ?? '';
        if (link === '') return { ok: false, reason: `The ad needs a link: where ${LABEL} sends people.` };
        const cta = creative.callToAction ?? (lead ? 'SIGN_UP' : 'LEARN_MORE');
        if (!CALLS_TO_ACTION.includes(cta)) return { ok: false, reason: `${LABEL} takes the calls to action ${CALLS_TO_ACTION.join(', ')}.` };
        if (lead && !LEAD_CALLS.has(cta)) return { ok: false, reason: `A lead ad at ${LABEL} takes the calls to action ${[...LEAD_CALLS].join(', ')}.` };
        const givenForm = spec.leadFormRef ?? null;
        const form = givenForm === null ? spec.leadForm : null;
        if (lead && form === null && givenForm === null) return { ok: false, reason: `The ${spec.objective} objective needs a lead form.` };
        if (!lead && (spec.leadForm !== null || givenForm !== null)) return { ok: false, reason: `At ${LABEL} a lead form goes only with the ${RULES.leadObjectives.join(' or ')} objective.` };
        if (form?.thankYou?.callToAction === 'call-business' && (form.thankYou.link ?? '').trim() === '') return { ok: false, reason: `The lead form's thank-you screen calls the business: give the phone number to call.` };
        const page = spec.pageRef ?? firstPage(tokens);
        if (page === null) return { ok: false, reason: `${LABEL} runs an ad as a Page, and the sign-in shared none. Sign in again and choose a Page.` };
        const pageToken = form === null ? null : pageTokenOf(tokens, page);
        if (form !== null && pageToken === undefined) return { ok: false, reason: `The sign-in here does not cover the Page this ad runs as, which its lead form needs. Sign in again and choose that Page.` };
        const instagram = spec.instagramRef === null || spec.instagramRef === undefined ? null : idOf(spec.instagramRef);
        const special = [...new Set((spec.specialAdCategories ?? []).map((c) => SPECIAL[c] ?? refuse(`${LABEL} takes the special ad categories ${Object.keys(SPECIAL).join(', ')}.`)))];
        const countries = [...(spec.targeting?.countries ?? [])];
        if (spec.adSet.ref === null && countries.length === 0) return { ok: false, reason: `An Ad set at ${LABEL} needs at least one country.` };
        const minor = toMinor(spec.budget.amountMicros, spec.budget.currency);
        if (minor < 1) return { ok: false, reason: `${LABEL} takes a budget of at least one unit of the currency.` };
        if (spec.budget.kind === 'lifetime' && spec.endsAt === null && spec.adSet.ref === null) return { ok: false, reason: `A lifetime budget at ${LABEL} needs an end date on the Ad set.` };
        const budgetForm = { [spec.budget.kind === 'daily' ? 'daily_budget' : 'lifetime_budget']: String(minor), bid_strategy: 'LOWEST_COST_WITHOUT_CAP' };

        let campaignRef = spec.campaign.ref;
        const adSetGiven = spec.adSet.ref;
        let dynamic: boolean | null = null;
        if (adSetGiven !== null) {
          const set = await get(`/${idOf(adSetGiven)}`, user, { fields: 'campaign_id,is_dynamic_creative' }, 'reading the Ad set');
          campaignRef ??= str(set['campaign_id']) ?? null;
          dynamic = set['is_dynamic_creative'] === true;
        }
        checkShape(creative, lead, dynamic);
        const options = dynamic ?? hasOptions(creative);
        let setBudget = false;
        if (adSetGiven === null) setBudget = campaignRef === null ? spec.budgetAt === 'ad-set' : budgetOf(await get(`/${idOf(campaignRef)}`, user, { fields: 'daily_budget,lifetime_budget' }, 'reading the Ad campaign'), spec.budget.currency) === null;
        const targeting = adSetGiven === null ? targetingFor(spec, special) : null;

        if (campaignRef === null) {
          campaignRef = await create(
            `${act}/campaigns`,
            user,
            {
              name: cut(spec.campaign.name, 400),
              objective: meant.objective,
              status,
              special_ad_categories: JSON.stringify(special),
              ...(special.length === 0 || countries.length === 0 ? {} : { special_ad_category_country: JSON.stringify([...new Set(countries.map((c) => c.toUpperCase()))]) }),
              ...(setBudget ? { is_adset_budget_sharing_enabled: spec.shareBudget === true ? 'true' : 'false' } : budgetForm),
              adlabels: labelsOf(spec.campaign.key),
            },
            'campaign',
            spec.campaign.key,
            'making the Ad campaign',
            'campaign',
          );
          made.campaignRef = campaignRef;
        }

        let adSetRef = adSetGiven;
        if (adSetRef === null) {
          const starts = Date.parse(spec.startsAt);
          adSetRef = await create(
            `${act}/adsets`,
            user,
            {
              name: cut(spec.adSet.name, 400),
              campaign_id: campaignRef,
              billing_event: 'IMPRESSIONS',
              optimization_goal: meant.goal,
              status,
              targeting: JSON.stringify(targeting),
              ...(Number.isFinite(starts) && starts > now() + 60_000 ? { start_time: String(Math.floor(starts / 1000)) } : {}),
              ...(spec.endsAt === null ? {} : { end_time: endOf(spec.endsAt) }),
              ...(lead ? { promoted_object: JSON.stringify({ page_id: page }), destination_type: 'ON_AD' } : location === 'website' ? { destination_type: 'WEBSITE' } : {}),
              ...(options ? { is_dynamic_creative: 'true' } : {}),
              ...(setBudget ? budgetForm : {}),
              adlabels: labelsOf(spec.adSet.key),
            },
            'adset',
            spec.adSet.key,
            'making the Ad set',
            'ad-set',
          );
          made.adSetRef = adSetRef;
        }

        let leadFormRef: string | null = null;
        if (givenForm !== null && lead) {
          leadFormRef = idOf(givenForm);
          formPages.set(leadFormRef, page);
        } else if (form !== null && pageToken !== null && pageToken !== undefined) leadFormRef = await leadFormOf(page, pageToken, spec, form, link);
        const named = creativeName(spec.name, spec.key);
        let creativeRef = spec.creativeRef ?? null;
        if (creativeRef === null && spec.creativeUnsure === true) {
          creativeRef = await creativeNamed(act, user, named);
          if (creativeRef === null) {
            return {
              ok: false,
              reason: `${LABEL} may have made this ad's creative when an earlier answer was lost, and holds none named "${named}" yet.`,
              unsure: 'creative',
              ...(Object.keys(made).length === 0 ? {} : { made }),
            };
          }
        }
        creativeRef ??= await create(`${act}/adcreatives`, user, { name: named, ...creativeBody(creative, cta, leadFormRef, page, instagram, options) }, 'creative', spec.key, 'making the creative', 'creative');
        made.creativeRef = creativeRef;
        const adRef = await create(
          `${act}/ads`,
          user,
          { name: cut(spec.name, 400), adset_id: adSetRef, creative: JSON.stringify({ creative_id: creativeRef }), status, adlabels: labelsOf(spec.key) },
          'ad',
          spec.key,
          'making the ad',
          'ad',
        );
        let delivery: { status: AdDelivery; reason: string | null } = { status: app.createPaused === true ? 'paused' : 'in-review', reason: null };
        try {
          delivery = deliveryOf(await get(`/${adRef}`, user, { fields: 'effective_status,ad_review_feedback' }, 'reading the new ad'));
        } catch {
        }
        return { ok: true, ref: adRef, status: delivery.status, reason: delivery.reason, leadFormRef, campaignRef, adSetRef };
      } catch (error) {
        const kept = Object.keys(made).length === 0 ? {} : { made };
        if (error instanceof MaybeMade) return { ok: false, reason: error.message, unsure: error.step, ...kept };
        return { ...refusalOf(error, LABEL), ...kept };
      }
    },

    async update(token, accountRef, ref, change, level = 'ad') {
      try {
        const user = (await tokensOf(token)).access;
        const id = idOf(ref);
        if (level === 'campaign') {
          if (change.endsAt !== undefined || change.creatives !== undefined) return { ok: false, reason: `At ${LABEL} an Ad campaign takes a name and a budget; its end is its Ad sets' and its creatives its ads'.` };
          if (change.name !== undefined) await post(`/${id}`, user, { name: cut(change.name, 400) }, "renaming the Ad campaign");
          if (change.budget !== undefined) await sendBudget(user, id, null, change.budget);
          return { ok: true };
        }
        if (level === 'ad-set') {
          if (change.creatives !== undefined) return { ok: false, reason: `At ${LABEL} an Ad set's creatives are its ads'.` };
          const form: Record<string, string> = {};
          if (change.budget !== undefined) {
            const minor = toMinor(change.budget.amountMicros, change.budget.currency);
            if (minor < 1) return { ok: false, reason: `${LABEL} takes a budget of at least one unit of the currency.` };
            if (budgetOf(await get(`/${id}`, user, { fields: 'daily_budget,lifetime_budget' }, 'reading the Ad set'), change.budget.currency) === null) return { ok: false, reason: `This Ad set's Ad campaign holds the budget at ${LABEL}; change the Ad campaign's budget instead.` };
            form[change.budget.kind === 'daily' ? 'daily_budget' : 'lifetime_budget'] = String(minor);
          }
          if (change.name !== undefined) form['name'] = cut(change.name, 400);
          if (change.endsAt !== undefined) form['end_time'] = endOf(change.endsAt);
          if (Object.keys(form).length > 0) await post(`/${id}`, user, form, 'changing the Ad set');
          return { ok: true };
        }
        const ad = await get(`/${id}`, user, { fields: 'adset_id,campaign_id,adset{is_dynamic_creative},creative{object_story_spec,asset_feed_spec}' }, 'reading the ad');
        const form: Record<string, string> = {};
        if (change.name !== undefined) form['name'] = cut(change.name, 400);
        if (change.creatives !== undefined) {
          const creative = change.creatives['feed'] ?? Object.values(change.creatives)[0];
          if (creative === undefined) return { ok: false, reason: `The ad needs a creative for ${LABEL}.` };
          const was = obj(ad['creative']);
          const old = obj(was['object_story_spec']);
          const oldLink = obj(old['link_data']);
          const oldFeed = obj(was['asset_feed_spec']);
          const page = str(old['page_id']);
          if (page === undefined || (Object.keys(oldLink).length === 0 && Object.keys(oldFeed).length === 0)) return { ok: false, reason: `This ad's creative was made at ${LABEL} in a form changed only in Ads Manager.` };
          const formRef = formRefOf(old);
          const oldTypes: unknown[] = Array.isArray(oldFeed['call_to_action_types']) ? oldFeed['call_to_action_types'] : [];
          const oldCta = str(obj(oldLink['call_to_action'])['type']) ?? oldTypes.map(str).find((t) => t !== undefined);
          const cta = creative.callToAction ?? oldCta ?? (formRef === null ? 'LEARN_MORE' : 'SIGN_UP');
          if (formRef !== null && !LEAD_CALLS.has(cta)) return { ok: false, reason: `A lead ad at ${LABEL} takes the calls to action ${[...LEAD_CALLS].join(', ')}.` };
          const dynamic = obj(ad['adset'])['is_dynamic_creative'] === true;
          checkShape(creative, formRef !== null, dynamic);
          const instagram = str(old['instagram_user_id']) ?? null;
          const made = await create(`${actOf(accountRef)}/adcreatives`, user, { name: cut(change.name ?? 'Creative', 100), ...creativeBody(creative, cta, formRef, page, instagram, dynamic, keptOf(was)) }, 'creative', id, 'making the new creative', 'creative');
          form['creative'] = JSON.stringify({ creative_id: made });
        }
        if (Object.keys(form).length > 0) await post(`/${id}`, user, form, 'changing the ad');
        const adSetRef = str(ad['adset_id']) ?? null;
        const campaignRef = str(ad['campaign_id']);
        if (change.budget !== undefined) {
          if (campaignRef === undefined) return { ok: false, reason: `${LABEL} did not say which Ad campaign holds the ad.` };
          await sendBudget(user, campaignRef, adSetRef, change.budget);
        }
        if (change.endsAt !== undefined) {
          if (adSetRef === null) return { ok: false, reason: `${LABEL} did not say which Ad set holds the ad.` };
          await post(`/${idOf(adSetRef)}`, user, { end_time: endOf(change.endsAt) }, "changing the Ad set's end");
        }
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async setStatus(token, _accountRef, ref, want, level = 'ad') {
      try {
        const user = (await tokensOf(token)).access;
        const what = level === 'campaign' ? 'the Ad campaign' : level === 'ad-set' ? 'the Ad set' : 'the ad';
        await post(`/${idOf(ref)}`, user, { status: want === 'active' ? 'ACTIVE' : 'PAUSED' }, `${want === 'active' ? 'resuming' : 'pausing'} ${what}`);
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async remove(token, _accountRef, ref, level = 'ad') {
      try {
        const user = (await tokensOf(token)).access;
        const id = idOf(ref);
        const what = level === 'campaign' ? 'the Ad campaign' : level === 'ad-set' ? 'the Ad set' : 'the ad';
        const now = await get(`/${id}`, user, { fields: 'status,effective_status' }, `reading ${what}`);
        if (str(now['status']) !== 'DELETED' && str(now['effective_status']) !== 'DELETED') await call({ method: 'DELETE', path: `/${id}`, token: user }, `removing ${what}`);
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async removeAudience(token, _accountRef, ref) {
      try {
        const user = (await tokensOf(token)).access;
        await call({ method: 'DELETE', path: `/${idOf(ref)}`, token: user }, 'removing the audience');
        return { ok: true };
      } catch (error) {
        return error instanceof Trouble && error.kind === 'gone' ? { ok: true } : refusalOf(error, LABEL);
      }
    },

    async searchTargeting(token, accountRef, kind, query) {
      try {
        const user = (await tokensOf(token)).access;
        actOf(accountRef);
        const q = cut(query.trim(), 100);
        if (q === '') return { ok: true, results: [] };
        const results: (TargetRef & { kind: string | null; detail: string | null })[] = [];
        if (kind === 'places') {
          const got = await get('/search', user, { type: 'adgeolocation', q, location_types: JSON.stringify(SEARCHED_PLACES), limit: '25' }, 'the places search');
          for (const p of items(got['data'])) {
            const type = str(p['type']);
            const key = typeof p['key'] === 'number' ? String(p['key']) : str(p['key']);
            if (type === undefined || key === undefined || GEO_KEYS[type] === undefined) continue;
            const code = (str(p['country_code']) ?? (type === 'country' ? key : '')).toUpperCase();
            const name = str(p['name']) ?? key;
            const detail = [str(p['region']), str(p['country_name'])].filter((d): d is string => d !== undefined && d !== name).join(', ');
            results.push({ ref: `${type}:${/^[A-Z]{2}$/.test(code) ? code : ''}:${key}`, name, kind: type, detail: detail === '' ? null : detail });
          }
        } else if (kind === 'languages') {
          const got = await get('/search', user, { type: 'adlocale', q, limit: '25' }, 'the languages search');
          for (const l of items(got['data'])) {
            const key = num(l['key']);
            const name = str(l['name']);
            if (key !== undefined && name !== undefined) results.push({ ref: String(key), name, kind: null, detail: null });
          }
        } else {
          const got = await get('/search', user, { type: 'adinterest', q, limit: '25' }, 'the interests search');
          for (const i of items(got['data'])) {
            const id = typeof i['id'] === 'number' ? String(i['id']) : str(i['id']);
            const name = str(i['name']);
            if (id === undefined || name === undefined) continue;
            const given: unknown[] = Array.isArray(i['path']) ? i['path'] : [];
            const path = given.map(str).filter((s): s is string => s !== undefined);
            const above = path.slice(0, -1).join(' > ');
            results.push({ ref: id, name, kind: 'interest', detail: above === '' ? (str(i['topic']) ?? null) : above });
          }
        }
        return { ok: true, results };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async datasets(token, accountRef) {
      try {
        const user = (await tokensOf(token)).access;
        const list = await all(`${actOf(accountRef)}/adspixels`, user, { fields: 'id,name' }, "listing the ad account's datasets", { complete: false });
        const datasets: { ref: string; name: string; kind: string | null }[] = [];
        for (const d of list) {
          const ref = str(d['id']);
          if (ref !== undefined) datasets.push({ ref, name: str(d['name']) ?? ref, kind: 'pixel' });
        }
        return { ok: true, datasets };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async createSourceAudience(token, accountRef, name, source) {
      try {
        const user = (await tokensOf(token)).access;
        const most = SOURCE_DAYS[source.kind];
        const what = source.kind === 'website' ? "a dataset's visitors" : source.kind === 'page' ? "a Page's engagement" : "a lead form's openings";
        if (!Number.isInteger(source.days) || source.days < 1 || source.days > most) return { ok: false, reason: `${LABEL} keeps people in an audience from ${what} for 1 to ${most} days.` };
        const from =
          source.kind === 'website'
            ? { type: 'pixel', filter: { field: 'url', operator: 'i_contains', value: '' } }
            : source.kind === 'page'
              ? { type: 'page', filter: { field: 'event', operator: 'eq', value: 'page_engaged' } }
              : { type: 'lead', filter: { field: 'event', operator: 'eq', value: 'lead_generation_opened' } };
        const rule = { inclusions: { operator: 'or', rules: [{ event_sources: [{ id: idOf(source.ref), type: from.type }], retention_seconds: source.days * 86_400, filter: { operator: 'and', filters: [from.filter] } }] } };
        const made = await post(`${actOf(accountRef)}/customaudiences`, user, { name: cut(name, 200), rule: JSON.stringify(rule), prefill: 'true' }, 'making the audience');
        const ref = str(made['id']);
        return ref === undefined ? { ok: false, reason: `${LABEL} answered the audience without an id.` } : { ok: true, ref };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async leadForms(token, accountRef, pageRef) {
      try {
        const tokens = await tokensOf(token);
        actOf(accountRef);
        const page = idOf(pageRef);
        const pageToken = pageTokenOf(tokens, page);
        if (pageToken === undefined) return { ok: false, reason: `The sign-in here does not cover that Page, whose lead forms are read with its own access. Sign in again and choose that Page.` };
        const list = await all(`/${page}/leadgen_forms`, pageToken, { fields: 'id,name,status' }, "reading the Page's lead forms", { complete: false });
        const forms: { ref: string; name: string; status: string }[] = [];
        for (const f of list) {
          const ref = str(f['id']);
          const state = (str(f['status']) ?? 'ACTIVE').toLowerCase();
          if (ref === undefined || state === 'deleted') continue;
          formPages.set(ref, page);
          forms.push({ ref, name: str(f['name']) ?? ref, status: state });
        }
        return { ok: true, forms };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async ads(token, accountRef) {
      try {
        const user = (await tokensOf(token)).access;
        const act = actOf(accountRef);
        const account = await get(act, user, { fields: 'currency,timezone_name' }, 'reading the ad account');
        const currency = str(account['currency']) ?? 'USD';
        const at = now();
        const nowIso = new Date(at).toISOString();
        const from = at - WINDOW_DAYS * DAY_MS;
        const labels = 'adlabels{name}';
        const campaigns = await levelItems(user, `${act}/campaigns`, `id,name,objective,effective_status,daily_budget,lifetime_budget,updated_time,${labels}`, from, false, 'the Ad campaigns');
        const sets = await levelItems(user, `${act}/adsets`, `id,name,campaign_id,effective_status,start_time,end_time,created_time,daily_budget,lifetime_budget,updated_time,${labels}`, from, true, 'the Ad sets');
        const ads = await levelItems(user, `${act}/ads`, `id,name,adset_id,campaign_id,effective_status,created_time,updated_time,ad_review_feedback,issues_info,creative{object_story_spec},${labels}`, from, true, 'the ads');

        const outCampaigns: NetworkCampaign[] = [];
        const campaignById = new Map<string, NetworkCampaign>();
        for (const c of campaigns) {
          const ref = str(c['id']);
          if (ref === undefined) continue;
          const budget = budgetOf(c, currency);
          const { status: delivery, reason } = deliveryOf(c);
          const out: NetworkCampaign = { ref, key: keyOf(c), name: str(c['name']) ?? '', objective: OURS[str(c['objective']) ?? ''] ?? (str(c['objective']) ?? '').toLowerCase(), status: delivery, reason, budget, updatedAt: iso(c['updated_time']) ?? nowIso };
          outCampaigns.push(out);
          campaignById.set(ref, out);
        }
        const outSets: NetworkAdSet[] = [];
        const setById = new Map<string, { set: NetworkAdSet; budget: AdBudget | null }>();
        for (const s of sets) {
          const ref = str(s['id']);
          if (ref === undefined) continue;
          const startsAt = iso(s['start_time']) ?? iso(s['created_time']) ?? nowIso;
          const end = iso(s['end_time']);
          const endsAt = end !== null && Date.parse(end) > Date.parse(startsAt) ? end : null;
          const seen = deliveryOf(s);
          const finished = seen.status === 'active' && endsAt !== null && Date.parse(endsAt) <= at;
          const budget = budgetOf(s, currency);
          const out: NetworkAdSet = { ref, key: keyOf(s), campaignRef: str(s['campaign_id']) ?? '', name: str(s['name']) ?? '', status: finished ? 'ended' : seen.status, reason: finished ? null : seen.reason, startsAt, endsAt, updatedAt: iso(s['updated_time']) ?? nowIso, budget };
          outSets.push(out);
          setById.set(ref, { set: out, budget });
        }
        const objectiveOfAd = new Map<string, string>();
        for (const a of ads) {
          const ref = str(a['id']);
          const owner = campaignById.get(str(a['campaign_id']) ?? '');
          if (ref !== undefined && owner !== undefined) objectiveOfAd.set(ref, owner.objective);
        }
        const zone = str(account['timezone_name']) ?? 'UTC';
        const today = dayIn(zone, at);
        const days = await figures(user, act, addDays(today, -(WINDOW_DAYS - 1)), today, (adId) => objectiveOfAd.get(adId) ?? '');
        const newest = new Map<string, { ref: string; at: number }>();
        for (const a of ads) {
          const ref = str(a['id']);
          const key = keyOf(a);
          const made = Date.parse(iso(a['created_time']) ?? '');
          const was = key === null ? undefined : newest.get(key);
          const atMade = Number.isFinite(made) ? made : 0;
          if (ref !== undefined && key !== null && (was === undefined || atMade > was.at || (atMade === was.at && ref > was.ref))) newest.set(key, { ref, at: atMade });
        }
        const outAds: NetworkAd[] = [];
        for (const a of ads) {
          const ref = str(a['id']);
          if (ref === undefined) continue;
          const key = keyOf(a);
          const held = setById.get(str(a['adset_id']) ?? '');
          const campaign = campaignById.get(str(a['campaign_id']) ?? '');
          const seen = deliveryOf(a);
          const finished = seen.status === 'active' && held?.set.status === 'ended';
          const story = obj(obj(a['creative'])['object_story_spec']);
          const formRef = formRefOf(story);
          const page = str(story['page_id']);
          if (formRef !== null && page !== undefined) formPages.set(formRef, page);
          outAds.push({
            ref,
            key: key !== null && newest.get(key)?.ref === ref ? key : null,
            name: str(a['name']) ?? '',
            objective: campaign?.objective ?? '',
            status: finished ? 'ended' : seen.status,
            reason: finished ? null : seen.reason,
            budget: held?.budget ?? campaign?.budget ?? { kind: 'daily', amountMicros: 0, currency },
            startsAt: held?.set.startsAt ?? iso(a['created_time']) ?? nowIso,
            endsAt: held?.set.endsAt ?? null,
            updatedAt: iso(a['updated_time']) ?? nowIso,
            days: (days.get(ref) ?? []).sort((x, y) => x.day.localeCompare(y.day)),
            leadFormRef: formRef,
            adSetRef: str(a['adset_id']) ?? '',
          });
        }
        return { ok: true, ads: outAds, campaigns: outCampaigns, adSets: outSets };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async createAudience(token, accountRef, name, people) {
      try {
        const user = (await tokensOf(token)).access;
        const rows = rowsOf(people);
        const made = await post(`${actOf(accountRef)}/customaudiences`, user, { name: cut(name, 200), subtype: 'CUSTOM', customer_file_source: 'USER_PROVIDED_ONLY' }, 'making the audience');
        const ref = str(made['id']);
        if (ref === undefined) return { ok: false, reason: `${LABEL} answered the audience without an id.` };
        try {
          await upload(user, ref, 'users', rows);
        } catch (error) {
          await call({ method: 'DELETE', path: `/${idOf(ref)}`, token: user, timeoutMs: 15_000 }, 'removing the audience').catch(() => undefined);
          throw error;
        }
        return { ok: true, ref };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async replaceAudience(token, _accountRef, ref, people) {
      try {
        const user = (await tokensOf(token)).access;
        const rows = rowsOf(people);
        if (rows.length === 0) return { ok: false, reason: `None of these people has an email or phone ${LABEL} can match.` };
        await upload(user, ref, 'usersreplace', rows);
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async lookalike(token, accountRef, sourceRef, country, percent) {
      try {
        const user = (await tokensOf(token)).access;
        const ratio = Math.min(0.2, Math.max(0.01, percent / 100));
        const made = await post(
          `${actOf(accountRef)}/customaudiences`,
          user,
          { name: cut(`Lookalike ${percent}% (${country}) of ${sourceRef}`, 200), subtype: 'LOOKALIKE', origin_audience_id: idOf(sourceRef), lookalike_spec: JSON.stringify({ ratio }) },
          'making the lookalike audience',
        );
        const ref = str(made['id']);
        return ref === undefined ? { ok: false, reason: `${LABEL} answered the lookalike audience without an id.` } : { ok: true, ref };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async sendConversion(token, accountRef, event) {
      try {
        const user = (await tokensOf(token)).access;
        const pixel = event.datasetRef !== undefined ? event.datasetRef : await pixelOf(user, accountRef);
        if (pixel === null) return { ok: false, reason: `The ad account has no ${LABEL} dataset (pixel) to send conversions to; make one in Events Manager.` };
        const at = Date.parse(event.at);
        if (!Number.isFinite(at)) return { ok: false, reason: 'The conversion has no time.' };
        const lead = event.leadRef !== undefined && /^\d+$/.test(event.leadRef);
        const userData: Item = {
          ...(event.person.emailSha256 === null ? {} : { em: [event.person.emailSha256] }),
          ...(event.person.phoneSha256 === null ? {} : { ph: [event.person.phoneSha256] }),
          ...(event.clickId === null ? {} : { fbc: `fb.1.${at}.${event.clickId}` }),
          ...(lead ? { lead_id: event.leadRef } : {}),
        };
        const customData: Item = {
          ...(event.valueMicros === null || event.currency === null ? {} : { value: event.valueMicros / 1_000_000, currency: event.currency.toUpperCase() }),
          ...(lead ? { event_source: 'crm', lead_event_source: 'madOps' } : {}),
        };
        const data: Item = {
          event_name: event.name,
          event_time: Math.floor(at / 1000),
          event_id: event.eventId,
          action_source: 'system_generated',
          user_data: userData,
          ...(Object.keys(customData).length === 0 ? {} : { custom_data: customData }),
        };
        const reply = await post(`/${idOf(pixel)}/events`, user, { data: JSON.stringify([data]) }, 'the conversion', { timeoutMs: 20_000 });
        const received = num(reply['events_received']);
        const trace = str(reply['fbtrace_id']);
        const messages = Array.isArray(reply['messages']) ? reply['messages'].map((m: unknown) => (typeof m === 'string' ? m : JSON.stringify(m))) : [];
        return { ok: true, messages, ...(received === undefined ? {} : { received }), ...(trace === undefined ? {} : { trace }) };
      } catch (error) {
        const refusal = refusalOf(error, LABEL);
        if (error instanceof Unreached || (error instanceof Trouble && (error.kind === 'unavailable' || error.kind === 'throttled'))) return { ...refusal, retry: true };
        return refusal;
      }
    },

    async subscribeLeadPages(token) {
      try {
        await subscribePages((await tokensOf(token)).extra);
      } catch (error) {
        options.onError?.(error);
      }
    },

    async lead(token, notice) {
      const access = pageTokenOf(await tokensOf(token), notice.pageId);
      if (!access) throw new Error("The Meta sign-in does not cover the lead's Page.");
      const lead = await get(`/${idOf(notice.leadId)}`, access, { fields: LEAD_FIELDS }, 'reading the submitted lead');
      if (lead['id'] !== notice.leadId || lead['form_id'] !== notice.formId) throw new Error('Meta returned a different lead or form.');
      const read = await decodeLead(notice.leadId, notice.formId, lead, access);
      return { ...read, adRef: read.adRef ?? notice.adId ?? null };
    },

    async leads(token, _accountRef, formRef) {
      try {
        const tokens = await tokensOf(token);
        const user = tokens.access;
        const form = idOf(formRef);
        if (!formPages.has(form)) {
          let page: string | null = null;
          try {
            page = str(obj((await get(`/${form}`, user, { fields: 'page' }, 'reading the lead form'))['page'])['id']) ?? null;
          } catch (error) {
            if (error instanceof Trouble && error.kind === 'revoked') throw error;
          }
          formPages.set(form, page);
        }
        const page = formPages.get(form) ?? null;
        const pageToken = page === null ? undefined : pageTokenOf(tokens, page);
        const read = (access: string) =>
          all(`/${form}/leads`, access, { fields: LEAD_FIELDS }, "reading the lead form's answers", { complete: false, size: 200 });
        let answers: Item[];
        try {
          answers = await read(pageToken ?? user);
        } catch (error) {
          if (pageToken === undefined || !(error instanceof Trouble) || error.kind !== 'refused') throw error;
          answers = await read(user);
        }
        const out: NetworkLead[] = [];
        for (const l of answers) {
          const id = str(l['id']);
          if (id === undefined) continue;
          out.push(await decodeLead(id, formRef, l, pageToken ?? user));
        }
        return { ok: true, leads: out.sort((a, b) => a.at.localeCompare(b.at) || a.id.localeCompare(b.id)) };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },
  };
}
