// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays, dateOf, instantAt, isLocalDate, isTimeZone } from '@mados/shared/local-time';
import type { AdBudget, AdCreative, AdDay, AdDelivery, AdLevel, AdNetwork, AdRules, HashedPerson, NetworkAd, NetworkAdSet, NetworkCampaign } from '../providers.ts';
import { defaultBidding, type NetworkBidding } from '../ad-bidding.ts';
import { keywordCriteria, type KeywordCriterion } from '../ad-keywords.ts';
import { CAMPAIGN_FORMS, CONVERSATIONS, LOCAL_LEADS, SUBMISSIONS, campaignForms, leadAsset, localLeads, submission } from './google-ad-leads.ts';
import { googleSignIn } from './google.ts';
import { fingerprint } from './grants.ts';
import { Trouble, Unreached, callerFor, cut, num, obj, refusalOf, retryAfter, str, type Answer, type Call } from './http.ts';
import type { AdapterDeps, AppCredentials } from './live.ts';

const NAME = 'google-ads';
const LABEL = 'Google Ads';
const ADWORDS = 'https://www.googleapis.com/auth/adwords';
const DATAMANAGER = 'https://www.googleapis.com/auth/datamanager';
const DATA_MANAGER = 'https://datamanager.googleapis.com/v1';
const KEY = 'madosid';
const AD_NAME = 'madosname';
const GOAL = 'madosgoal';
const PLACEMENT = 'search';
const OBJECTIVES = ['traffic', 'leads', 'sales'] as const;
const CHANNELS = "campaign.advertising_channel_type IN ('SEARCH', 'DISPLAY')";
const DAYS = 37;
const CLICK_DAYS = 3;
const MEMBERS_PER_CALL = 10_000;
const MEMBERSHIP = `${30 * 86_400}s`;
const SEEN_LATE_MS = 15 * 60_000;
const NEVER = new Date(0).toISOString();
const SEARCH_BYTES = 64 * 1024 * 1024;
const DATASET_TYPES = ['UPLOAD_CLICKS', 'WEBPAGE'];
const LIST_DAYS = 540;

const RULES: AdRules = {
  placements: [PLACEMENT],
  objectives: OBJECTIVES,
  leadObjectives: [],
  maxHeadline: 30,
  maxText: 90,
  minDailyBudgetMicros: 1_000_000,
  minAudience: 0,
  targeting: ['countries', 'keywords', 'places', 'genders'],
  headlines: { min: 3, max: 15 },
  texts: { min: 2, max: 4 },
  needsLink: true,
};

export interface GoogleAdsApp extends AppCredentials {
  loginCustomerId?: string;
  createPaused?: boolean;
}

interface Customer {
  currency: string;
  timeZone: string;
}

const refuse = (reason: string) => new Trouble('refused', reason);

const digits = (value: unknown): string | undefined => {
  if (typeof value === 'string' && /^\d+$/.test(value)) return value;
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return String(value);
  return undefined;
};

function idRef(ref: string, what: string): string {
  if (!/^\d+$/.test(ref)) throw refuse(`"${ref}" is not a ${LABEL} ${what} id.`);
  return ref;
}

function adRef(ref: string): { group: string; ad: string } {
  const m = /^(\d+)~(\d+)$/.exec(ref);
  const group = m?.[1];
  const ad = m?.[2];
  if (group === undefined || ad === undefined) throw refuse(`"${ref}" is not a ${LABEL} ad id.`);
  return { group, ad };
}

const adResource = (ref: string): string => {
  const { group, ad } = adRef(ref);
  return `${group}~${ad}`;
};

const adRefOfName = (name: string | undefined): string | undefined => {
  const m = /adGroupAds\/(\d+)~(\d+)$/.exec(name ?? '');
  return m?.[1] === undefined || m[2] === undefined ? undefined : `${m[1]}~${m[2]}`;
};

const lastId = (name: string | undefined): string | undefined => /\/(\d+)$/.exec(name ?? '')?.[1];

function placeResource(ref: string): string {
  const id = /^(?:geoTargetConstants\/)?(\d+)$/.exec(ref.trim())?.[1];
  if (id === undefined) throw refuse(`"${ref}" is not a ${LABEL} place; find places with the targeting search.`);
  return `geoTargetConstants/${id}`;
}

function rawParams(value: unknown): { key: string; value: string }[] {
  const out: { key: string; value: string }[] = [];
  if (!Array.isArray(value)) return out;
  for (const item of value) {
    const p = obj(item);
    const key = str(p['key']);
    if (key !== undefined && typeof p['value'] === 'string') out.push({ key, value: p['value'] });
  }
  return out;
}

const paramsOf = (value: unknown): Map<string, string> => new Map(rawParams(value).map((p): [string, string] => [p.key.toLowerCase(), p.value]));

const params = (entries: Readonly<Record<string, string>>) =>
  Object.entries(entries)
    .filter(([, value]) => value !== '')
    .map(([key, value]) => ({ key, value }));

const keyValue = (key: string): string => key.replace(/[^0-9A-Za-z]/g, '').toLowerCase();

function keyOf(p: ReadonlyMap<string, string>): string | null {
  const v = p.get(KEY)?.toLowerCase();
  if (v === undefined || !/^[0-9a-f]{32}$/.test(v)) return null;
  return `${v.slice(0, 8)}-${v.slice(8, 12)}-${v.slice(12, 16)}-${v.slice(16, 20)}-${v.slice(20)}`;
}

function nameValue(name: string): string {
  const points = [...name];
  while (points.length > 0 && Buffer.byteLength(points.join(''), 'utf8') > 150) points.pop();
  return Buffer.from(points.join(''), 'utf8').toString('base64url');
}

function nameOf(p: ReadonlyMap<string, string>): string | undefined {
  const v = p.get(AD_NAME);
  if (v === undefined || !/^[A-Za-z0-9_-]+$/.test(v)) return undefined;
  return str(Buffer.from(v, 'base64url').toString('utf8'));
}

function instantOf(text: string | undefined, zone: string): string | null {
  const m = /^(\d{4}-\d{2}-\d{2})[ T](\d{2}:\d{2}:\d{2})/.exec(text ?? '');
  const day = m?.[1];
  const time = m?.[2];
  if (day === undefined || time === undefined || !isLocalDate(day)) return null;
  return new Date(instantAt(day, time, zone)).toISOString();
}

function startOf(startsAt: string, zone: string, nowMs: number): string | null {
  const at = Date.parse(startsAt);
  if (!Number.isFinite(at)) return null;
  const day = dateOf(at, zone);
  return day > dateOf(nowMs, zone) ? `${day} 00:00:00` : null;
}

function endOf(endsAt: string, zone: string): string {
  const at = Date.parse(endsAt);
  if (!Number.isFinite(at)) throw refuse(`${LABEL} needs the end as a date and time.`);
  return `${dateOf(at, zone)} 23:59:59`;
}

function changedSince(changes: ReadonlyMap<string, string>, since: string): boolean {
  const after = Date.parse(since) - SEEN_LATE_MS;
  return !Number.isFinite(after) || [...changes.values()].some((at) => Date.parse(at) > after);
}

const laterOf = (a: string | undefined, b: string | undefined): string => {
  if (a === undefined) return b ?? NEVER;
  if (b === undefined) return a;
  return a > b ? a : b;
};

function budgetOf(b: Record<string, unknown>, currency: string): AdBudget {
  const daily = num(b['amountMicros']);
  const total = num(b['totalAmountMicros']);
  if (str(b['period']) === 'CUSTOM_PERIOD' || (daily === undefined && total !== undefined)) return { kind: 'lifetime', amountMicros: total ?? 0, currency };
  return { kind: 'daily', amountMicros: daily ?? 0, currency };
}

const BIDDING_FIELDS = 'campaign.bidding_strategy_type, campaign.bidding_strategy, accessible_bidding_strategy.name, campaign.target_spend.cpc_bid_ceiling_micros, campaign.maximize_conversions.target_cpa_micros';

function campaignBidding(row: Record<string, unknown>): NetworkBidding {
  const c = obj(row['campaign']);
  const type = str(c['biddingStrategyType']) ?? 'UNKNOWN';
  const portfolio = str(c['biddingStrategy']);
  if (portfolio) return { strategy: 'external', name: str(obj(row['accessibleBiddingStrategy'])['name']) ?? portfolio };
  if (type === 'TARGET_SPEND') {
    const cap = num(obj(c['targetSpend'])['cpcBidCeilingMicros']);
    return { strategy: 'maximize_clicks', ...(cap && cap > 0 ? { maxCpcMicros: cap } : {}) };
  }
  if (type === 'MAXIMIZE_CONVERSIONS') {
    const target = num(obj(c['maximizeConversions'])['targetCpaMicros']);
    return { strategy: 'maximize_conversions', ...(target && target > 0 ? { targetCpaMicros: target } : {}) };
  }
  return type === 'MANUAL_CPC' ? { strategy: 'manual_cpc' } : { strategy: 'external', name: type };
}

function biddingOperation(bidding: NetworkBidding = defaultBidding) {
  switch (bidding.strategy) {
    case 'maximize_clicks':
      return { fields: { targetSpend: bidding.maxCpcMicros === undefined ? {} : { cpcBidCeilingMicros: bidding.maxCpcMicros } }, mask: 'target_spend.cpc_bid_ceiling_micros' };
    case 'maximize_conversions':
      return { fields: { maximizeConversions: bidding.targetCpaMicros === undefined ? {} : { targetCpaMicros: bidding.targetCpaMicros } }, mask: 'maximize_conversions.target_cpa_micros' };
    case 'manual_cpc':
      return { fields: { manualCpc: {} }, mask: 'manual_cpc.enhanced_cpc_enabled' };
    case 'external':
      throw refuse('This bidding strategy is managed in Google Ads.');
  }
}

function campaignDelivery(status: string, serving: string): AdDelivery {
  if (status === 'REMOVED' || serving === 'ENDED') return 'ended';
  return status === 'PAUSED' ? 'paused' : 'active';
}

function groupDelivery(status: string): AdDelivery {
  if (status === 'REMOVED') return 'ended';
  return status === 'PAUSED' ? 'paused' : 'active';
}

const APPROVED = ['APPROVED', 'APPROVED_LIMITED', 'AREA_OF_INTEREST_ONLY'];

function adDelivery(status: string, approval: string): AdDelivery {
  if (status === 'REMOVED') return 'ended';
  if (approval === 'DISAPPROVED') return 'rejected';
  if (status === 'PAUSED') return 'paused';
  return APPROVED.includes(approval) ? 'active' : 'in-review';
}

function adReason(delivery: AdDelivery, approval: string, summary: Record<string, unknown>): string | null {
  const topics = (Array.isArray(summary['policyTopicEntries']) ? summary['policyTopicEntries'] : [])
    .map((t) => str(obj(t)['topic']))
    .filter((t): t is string => t !== undefined)
    .map((t) => t.replace(/_/g, ' ').toLowerCase());
  const named = topics.length === 0 ? '' : `: ${topics.join(', ')}`;
  if (delivery === 'rejected') return `Google disapproved it${named}.`;
  if (approval === 'APPROVED_LIMITED') return `Google limits where it shows${named}.`;
  if (approval === 'AREA_OF_INTEREST_ONLY') return 'Google shows it only to people searching about the places it targets.';
  return null;
}

function adBody(creative: AdCreative): Record<string, unknown> {
  const link = creative.link?.trim() ?? '';
  if (link === '') throw refuse(`${LABEL} needs the link the ad sends people to.`);
  const headlines = [creative.headline, ...(creative.moreHeadlines ?? [])].map((t) => t.trim()).filter((t) => t !== '');
  const texts = [creative.text, ...(creative.moreTexts ?? [])].map((t) => t.trim()).filter((t) => t !== '');
  return { finalUrls: [link], responsiveSearchAd: { headlines: headlines.map((text) => ({ text })), descriptions: texts.map((text) => ({ text })) } };
}

const creativeOf = (creatives: Readonly<Record<string, AdCreative>>): AdCreative => {
  const creative = creatives[PLACEMENT] ?? Object.values(creatives)[0];
  if (creative === undefined) throw refuse(`${LABEL} needs the search ad's headlines, texts and link.`);
  return creative;
};

const identifiersOf = (person: HashedPerson): Record<string, string>[] => [
  ...(person.emailSha256 === null ? [] : [{ emailAddress: person.emailSha256 }]),
  ...(person.phoneSha256 === null ? [] : [{ phoneNumber: person.phoneSha256 }]),
];

export function googleAds(app: GoogleAdsApp, deps: Pick<AdapterDeps, 'network' | 'keeper' | 'signIn' | 'now'>, options: { version?: string } = {}): AdNetwork {
  const { keeper, signIn, now } = deps;
  const base = `https://googleads.googleapis.com/${options.version ?? 'v26'}`;
  const http = callerFor(deps.network, ['oauth2.googleapis.com', 'googleads.googleapis.com', 'datamanager.googleapis.com']);
  const login = app.loginCustomerId === undefined || app.loginCustomerId.trim() === '' ? null : app.loginCustomerId.replace(/-/g, '').trim();
  if (login !== null && !/^\d{10}$/.test(login)) throw new Error('The Google Ads manager account id (loginCustomerId) must be 10 digits.');
  const customers = new Map<string, Customer>();
  const managers = new Map<string, string>();
  const managerFor = (cid: string): string | null => managers.get(cid) ?? login;
  const countries = new Map<string, string>();
  const actions = new Map<string, string>();

  function failure(answer: Answer, what: string): Trouble {
    const raw = obj(answer.json());
    const later = retryAfter(answer);
    if (typeof raw['error'] === 'string') {
      const oauth = raw['error'];
      const said = str(raw['error_description']) ?? oauth;
      if (oauth === 'invalid_grant' || answer.status === 401) return new Trouble('revoked', `${LABEL} no longer accepts this sign-in (${said}). Connect it again.`, { code: oauth, retryAfterSeconds: later });
      if (answer.status === 429 || answer.status >= 500) return new Trouble('unavailable', `Google's sign-in is busy or down: ${said}`, { code: oauth, retryAfterSeconds: later });
      return new Trouble('refused', `${LABEL} refused ${what}: ${said}`, { code: oauth });
    }
    const e = raw['error'] === undefined ? raw : obj(raw['error']);
    const status = str(e['status']) ?? '';
    const details = Array.isArray(e['details']) ? e['details'].map(obj) : [];
    const failed = details.find((d) => Array.isArray(d['errors']));
    const errors: unknown[] = failed !== undefined && Array.isArray(failed['errors']) ? failed['errors'] : [];
    const first = obj(errors[0]);
    const entry = Object.entries(obj(first['errorCode']))[0];
    const family = entry?.[0] ?? '';
    const given: unknown = entry?.[1];
    const value = typeof given === 'string' ? given : '';
    const reason = details.map((d) => str(d['reason'])).find((r) => r !== undefined) ?? '';
    const code = family !== '' ? `${family}.${value}` : reason || status || String(answer.status);
    const elements = obj(first['location'])['fieldPathElements'];
    const path = (Array.isArray(elements) ? elements : [])
      .map((f) => str(obj(f)['fieldName']))
      .filter((f): f is string => f !== undefined)
      .join('.');
    const findings = obj(obj(first['details'])['policyFindingDetails'])['policyTopicEntries'];
    const topics = (Array.isArray(findings) ? findings : [])
      .map((t) => str(obj(t)['topic']))
      .filter((t): t is string => t !== undefined)
      .map((t) => t.replace(/_/g, ' ').toLowerCase());
    const said = `${str(first['message']) ?? str(e['message']) ?? `answered ${answer.status}`}${topics.length === 0 ? '' : ` (${topics.join(', ')})`}${path === '' ? '' : ` (at ${path})`}`;
    const extra = { code, retryAfterSeconds: later };
    if (answer.status === 401 || status === 'UNAUTHENTICATED' || family === 'authenticationError') return new Trouble('revoked', `${LABEL} no longer accepts this sign-in (${said}). Connect it again.`, extra);
    if (family === 'authorizationError' && value === 'USER_PERMISSION_DENIED') return new Trouble('revoked', `${LABEL} says this sign-in no longer reaches the account (${said}). Connect it again with a Google account that has access.`, extra);
    if (/RESOURCE_(TEMPORARILY_)?EXHAUSTED/.test(`${value} ${status} ${reason}`) || answer.status === 429) return new Trouble('unavailable', `${LABEL}'s limits were reached for now: ${said}`, { code, retryAfterSeconds: later ?? 60 });
    if (answer.status >= 500 || ['UNAVAILABLE', 'INTERNAL', 'DEADLINE_EXCEEDED'].includes(status) || family === 'internalError' || value === 'TRANSIENT_ERROR') return new Trouble('unavailable', `${LABEL} failed on its side: ${said}`, extra);
    if (reason === 'ACCESS_TOKEN_SCOPE_INSUFFICIENT') return new Trouble('refused', `${LABEL} refused ${what}: the sign-in did not allow it. Connect ${LABEL} again and allow audience lists and conversions.`, extra);
    return new Trouble('refused', `${LABEL} refused ${what}: ${said}`, extra);
  }

  async function call(c: Call, what: string): Promise<Record<string, unknown>> {
    const answer = await http(c);
    if (answer.status >= 200 && answer.status < 300) return obj(answer.json());
    throw failure(answer, what);
  }

  const google = googleSignIn({ app, name: NAME, label: LABEL, scopes: [ADWORDS, DATAMANAGER], signIn, keeper, now, call, http });
  const policy = google.policy;

  const adsHeaders = (access: string, cid: string): Record<string, string> => {
    const manager = managerFor(cid);
    return { authorization: `Bearer ${access}`, ...(manager === null ? {} : { 'login-customer-id': manager }) };
  };
  const managerHeaders = (access: string, cid: string): Record<string, string> => {
    const manager = managerFor(cid);
    return { authorization: `Bearer ${access}`, ...(manager === null ? {} : { 'login-account': `accountTypes/GOOGLE_ADS/accounts/${manager}` }) };
  };

  async function accessOf(token: string): Promise<string> {
    const got = await keeper.tokens(token, policy);
    if (got === 'refreshing') throw new Trouble('unavailable', `The ${LABEL} sign-in is being renewed; try again in a moment.`);
    return got.tokens.access;
  }

  const customerId = (ref: string): string => {
    const [own = '', through] = ref.split('@');
    const id = own.replace(/-/g, '');
    if (!/^\d+$/.test(id)) throw refuse(`"${ref}" is not a ${LABEL} account id.`);
    if (through !== undefined && /^\d{10}$/.test(through)) managers.set(id, through);
    return id;
  };

  async function search(access: string, cid: string, query: string, what: string): Promise<Record<string, unknown>[]> {
    const rows: Record<string, unknown>[] = [];
    let pageToken: string | undefined;
    for (;;) {
      const body = await call(
        { method: 'POST', url: `${base}/customers/${cid}/googleAds:search`, headers: adsHeaders(access, cid), json: pageToken === undefined ? { query } : { query, pageToken }, timeoutMs: 60_000, maxBytes: SEARCH_BYTES },
        what,
      );
      if (Array.isArray(body['results'])) for (const r of body['results']) rows.push(obj(r));
      pageToken = str(body['nextPageToken']);
      if (pageToken === undefined) return rows;
    }
  }

  async function keywordsOf(access: string, cid: string, level: 'ad_group' | 'campaign') {
    const field = `${level}_criterion`;
    const campaign = level === 'campaign';
    const rows = await search(
      access,
      cid,
      `SELECT ${level}.id, ${field}.keyword.text, ${field}.keyword.match_type, ${field}.negative FROM ${field} WHERE ${CHANNELS} AND ${field}.type = 'KEYWORD' AND ${field}.status != 'REMOVED'${campaign ? ' AND campaign_criterion.negative = TRUE' : ''} ORDER BY ${field}.criterion_id`,
      "reading the account's keywords",
    );
    const byParent = new Map<string, KeywordCriterion[]>();
    for (const row of rows) {
      const id = digits(obj(row[campaign ? 'campaign' : 'adGroup'])['id']);
      const criterion = obj(row[campaign ? 'campaignCriterion' : 'adGroupCriterion']);
      const keyword = obj(criterion['keyword']);
      const text = str(keyword['text']);
      const matchType = str(keyword['matchType'])?.toLowerCase();
      if (id === undefined || text === undefined || (matchType !== 'broad' && matchType !== 'phrase' && matchType !== 'exact')) continue;
      const list = byParent.get(id) ?? [];
      list.push({ text, matchType, negative: criterion['negative'] === true });
      byParent.set(id, list);
    }
    return byParent;
  }

  async function mutate(access: string, cid: string, operations: readonly Record<string, unknown>[], what: string): Promise<Record<string, unknown>[]> {
    const body = await call({ method: 'POST', url: `${base}/customers/${cid}/googleAds:mutate`, headers: adsHeaders(access, cid), json: { mutateOperations: operations, partialFailure: false }, timeoutMs: 60_000 }, what);
    return Array.isArray(body['mutateOperationResponses']) ? body['mutateOperationResponses'].map(obj) : [];
  }

  async function customerOf(access: string, cid: string): Promise<Customer> {
    const known = customers.get(cid);
    if (known) return known;
    const c = obj(obj((await search(access, cid, 'SELECT customer.currency_code, customer.time_zone FROM customer LIMIT 1', 'reading the account'))[0])['customer']);
    const zone = str(c['timeZone']);
    const found = { currency: str(c['currencyCode']) ?? 'USD', timeZone: zone !== undefined && isTimeZone(zone) ? zone : 'UTC' };
    customers.set(cid, found);
    return found;
  }

  async function locationsOf(access: string, cid: string, codes: readonly string[]): Promise<string[]> {
    const wanted = [...new Set(codes.map((c) => c.trim().toUpperCase()))];
    for (const c of wanted) if (!/^[A-Z]{2}$/.test(c)) throw refuse(`"${c}" is not a country code.`);
    const missing = wanted.filter((c) => !countries.has(c));
    if (missing.length > 0) {
      const rows = await search(
        access,
        cid,
        `SELECT geo_target_constant.resource_name, geo_target_constant.country_code FROM geo_target_constant WHERE geo_target_constant.country_code IN (${missing.map((c) => `'${c}'`).join(', ')}) AND geo_target_constant.target_type = 'Country' AND geo_target_constant.status = 'ENABLED'`,
        'looking up the countries',
      );
      for (const r of rows) {
        const g = obj(r['geoTargetConstant']);
        const code = str(g['countryCode'])?.toUpperCase();
        const name = str(g['resourceName']);
        if (code !== undefined && name !== undefined && !countries.has(code)) countries.set(code, name);
      }
    }
    return wanted.map((c) => {
      const name = countries.get(c);
      if (name === undefined) throw refuse(`${LABEL} has no country ${c} to target.`);
      return name;
    });
  }

  async function changesOf(access: string, cid: string, zone: string): Promise<Map<string, string> | null> {
    const out = new Map<string, string>();
    const today = dateOf(now(), zone);
    const rows = await search(
      access,
      cid,
      `SELECT change_status.resource_type, change_status.last_change_date_time, change_status.campaign, change_status.campaign_budget, change_status.ad_group, change_status.ad_group_ad, change_status.asset, change_status.campaign_asset FROM change_status WHERE change_status.last_change_date_time >= '${addDays(today, -29)}' AND change_status.last_change_date_time <= '${addDays(today, 1)}' ORDER BY change_status.last_change_date_time DESC LIMIT 10000`,
      "reading the account's changes",
    ).catch((error: unknown) => {
      if (error instanceof Trouble && error.kind === 'refused') return null;
      throw error;
    });
    if (rows === null) return null;
    for (const r of rows) {
      const c = obj(r['changeStatus']);
      const type = str(c['resourceType']) ?? '';
      const at = instantOf(str(c['lastChangeDateTime']), zone);
      const asset = str(c['campaignAsset']) ?? str(c['asset']);
      if (asset && at) out.set(asset, laterOf(out.get(asset), at));
      const name =
        type === 'AD_GROUP_AD'
          ? str(c['adGroupAd'])
          : type.startsWith('AD_GROUP')
            ? str(c['adGroup'])
            : type === 'CAMPAIGN_BUDGET'
              ? str(c['campaignBudget'])
              : type.startsWith('CAMPAIGN')
                ? str(c['campaign'])
                : undefined;
      if (at === null || name === undefined) continue;
      out.set(name, laterOf(out.get(name), at));
    }
    return out;
  }

  async function placeOf(access: string, cid: string, level: AdLevel, ref: string): Promise<{ campaign: string; budget: string | undefined; adParams: { key: string; value: string }[] }> {
    const query =
      level === 'campaign'
        ? `SELECT campaign.id, campaign.campaign_budget FROM campaign WHERE campaign.id = ${idRef(ref, 'campaign')}`
        : level === 'ad-set'
          ? `SELECT campaign.id, campaign.campaign_budget FROM ad_group WHERE ad_group.id = ${idRef(ref, 'Ad set')}`
          : `SELECT campaign.id, campaign.campaign_budget, ad_group_ad.ad.url_custom_parameters FROM ad_group_ad WHERE ad_group_ad.resource_name = 'customers/${cid}/adGroupAds/${adResource(ref)}'`;
    const row = (await search(access, cid, query, 'reading it'))[0];
    const campaign = digits(obj(row?.['campaign'])['id']);
    if (row === undefined || campaign === undefined) throw new Trouble('gone', `${LABEL} has no such ${level === 'ad-set' ? 'Ad set' : level === 'campaign' ? 'Ad campaign' : 'ad'}.`);
    return { campaign, budget: str(obj(row['campaign'])['campaignBudget']), adParams: rawParams(obj(obj(row['adGroupAd'])['ad'])['urlCustomParameters']) };
  }

  async function conversionAction(access: string, cid: string): Promise<string> {
    const known = actions.get(cid);
    if (known !== undefined) return known;
    const find = async (): Promise<string | undefined> => {
      const rows = await search(
        access,
        cid,
        "SELECT conversion_action.id FROM conversion_action WHERE conversion_action.type = 'UPLOAD_CLICKS' AND conversion_action.status = 'ENABLED' ORDER BY conversion_action.id LIMIT 1",
        "reading the account's conversion actions",
      );
      return digits(obj(obj(rows[0])['conversionAction'])['id']);
    };
    let id = await find();
    if (id === undefined) {
      try {
        const made = await mutate(access, cid, [{ conversionActionOperation: { create: { name: 'madOps conversions', type: 'UPLOAD_CLICKS', category: 'DEFAULT', status: 'ENABLED' } } }], 'making a conversion action');
        id = lastId(str(obj(made[0]?.['conversionActionResult'])['resourceName']));
      } catch (error) {
        id = await find();
        if (id === undefined) throw error;
      }
    }
    if (id === undefined) throw new Trouble('unavailable', `${LABEL} made no conversion action.`);
    actions.set(cid, id);
    return id;
  }

  const destinationOf = (cid: string, product: string) => ({
    operatingAccount: { accountType: 'GOOGLE_ADS', accountId: cid },
    ...(managerFor(cid) === null ? {} : { loginAccount: { accountType: 'GOOGLE_ADS', accountId: managerFor(cid) } }),
    productDestinationId: product,
  });

  const CONSENT = { adUserData: 'CONSENT_GRANTED', adPersonalization: 'CONSENT_GRANTED' };

  async function ingest(access: string, cid: string, list: string, people: readonly HashedPerson[]): Promise<void> {
    const members: Record<string, unknown>[] = [];
    for (const person of people) {
      const ids = identifiersOf(person);
      if (ids.length > 0) members.push({ userData: { userIdentifiers: ids } });
    }
    for (let at = 0; at < members.length; at += MEMBERS_PER_CALL) {
      await call(
        {
          method: 'POST',
          url: `${DATA_MANAGER}/audienceMembers:ingest`,
          headers: { authorization: `Bearer ${access}` },
          json: { destinations: [destinationOf(cid, list)], audienceMembers: members.slice(at, at + MEMBERS_PER_CALL), consent: CONSENT, encoding: 'HEX', termsOfService: { customerMatchTermsOfServiceStatus: 'ACCEPTED' } },
          timeoutMs: 120_000,
        },
        "sending the audience's people",
      );
    }
  }

  async function readSubmissions(token: string, accountRef: string, filter: { since?: string; formRef?: string }) {
    try {
      const access = await accessOf(token);
      const cid = customerId(accountRef);
      const conditions: string[] = [];
      if (filter.formRef) conditions.push(`lead_form_submission_data.asset = 'customers/${cid}/assets/${idRef(filter.formRef, 'asset')}'`);
      if (filter.since) {
        const after = addDays(dateOf(Date.parse(filter.since), (await customerOf(access, cid)).timeZone), -1);
        conditions.push(`lead_form_submission_data.submission_date_time >= '${after}'`);
      }
      const query = SUBMISSIONS + (conditions.length ? ` WHERE ${conditions.join(' AND ')}` : '');
      const rows = await search(access, cid, query, 'reading lead form submissions');
      return { ok: true as const, leads: rows.flatMap(submission) };
    } catch (error) {
      return refusalOf(error, LABEL);
    }
  }

  return {
    name: NAME,
    label: LABEL,
    signInUrl: 'https://accounts.google.com/o/oauth2/v2/auth',
    closedToOutsideAgents: true,
    clickKinds: ['gclid'],
    rules: { ...RULES, createsPaused: app.createPaused === true },
    signIn: {
      authorize: (place, origin) => google.authorize(place, origin),
      checkState: (state, place) => signIn.check(state, place, NAME),
    },

    async connect(code, context) {
      if (!context) return { ok: false, reason: `Connect ${LABEL} through its sign-in link.` };
      try {
        const first = await google.exchange(code, context.state);
        const scopes = (first.extra?.['scope'] ?? '').split(' ');
        if (!scopes.includes(ADWORDS)) return { ok: true, accounts: [], pages: [], token: 'none', rights: [] };
        const listed = await call({ method: 'GET', url: `${base}/customers:listAccessibleCustomers`, headers: { authorization: `Bearer ${first.access}` }, timeoutMs: 30_000 }, 'listing the accounts');
        const ids = (Array.isArray(listed['resourceNames']) ? listed['resourceNames'] : []).map((r) => (typeof r === 'string' ? /^customers\/(\d+)$/.exec(r)?.[1] : undefined)).filter((id): id is string => id !== undefined);
        const accounts: { ref: string; name: string; currency: string; timeZone: string }[] = [];
        let skipped: string | null = null;
        const add = (c: Record<string, unknown>, id: string, through: string | null) => {
          if (accounts.some((a) => customerId(a.ref) === id)) return;
          const zone = str(c['timeZone']);
          const found = { currency: str(c['currencyCode']) ?? 'USD', timeZone: zone !== undefined && isTimeZone(zone) ? zone : 'UTC' };
          customers.set(id, found);
          const name = str(c['descriptiveName']) ?? `${LABEL} ${id.slice(0, 3)}-${id.slice(3, 6)}-${id.slice(6)}`;
          accounts.push({ ref: through === null ? id : `${id}@${through}`, name: c['testAccount'] === true ? `${name} (test account)` : name, ...found });
        };
        for (const id of ids) {
          try {
            const c = obj(obj((await search(first.access, id, 'SELECT customer.id, customer.descriptive_name, customer.currency_code, customer.time_zone, customer.manager, customer.test_account, customer.status FROM customer LIMIT 1', 'reading an account'))[0])['customer']);
            if ((str(c['status']) ?? 'ENABLED') !== 'ENABLED') continue;
            if (c['manager'] !== true) {
              add(c, id, null);
              continue;
            }
            managers.set(id, id);
            const clients = await search(first.access, id, 'SELECT customer_client.id, customer_client.descriptive_name, customer_client.currency_code, customer_client.time_zone, customer_client.manager, customer_client.test_account, customer_client.status FROM customer_client WHERE customer_client.level = 1', 'listing the accounts it manages');
            for (const row of clients) {
              const k = obj(row['customerClient']);
              const child = digits(k['id']);
              if (child === undefined || k['manager'] === true || (str(k['status']) ?? 'ENABLED') !== 'ENABLED') continue;
              managers.set(child, id);
              add(k, child, id);
            }
          } catch (error) {
            if (error instanceof Trouble && (error.kind === 'refused' || error.kind === 'revoked' || error.kind === 'gone')) {
              skipped ??= error.message;
              continue;
            }
            throw error;
          }
        }
        if (accounts.length === 0) return { ok: false, reason: skipped ?? `This Google account reaches no ${LABEL} account that runs ads (manager accounts are left out). Make one in Google Ads, or ask its owner for access, then connect again.` };
        const subject = accounts.map((a) => customerId(a.ref)).sort()[0] ?? '';
        const refresh = await google.lasting(first, context.place, subject);
        if (refresh === null) return { ok: false, reason: `Google did not hand back a lasting sign-in. Remove this app's access in the Google account's security settings, then connect again.` };
        const token = await keeper.keep(context.place, { network: NAME, subject, refs: accounts.map((a) => a.ref), tokens: { ...first, refresh }, app: fingerprint(app.clientId) });
        return { ok: true, accounts, pages: [], token, rights: ['ads'] };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async revoke(token) {
      await keeper.release(token, (tokens) => google.giveBack(tokens));
    },

    async publish(token, accountRef, spec) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const ad = adBody(creativeOf(spec.creatives));
        const { timeZone } = await customerOf(access, cid);
        const paused = app.createPaused === true;
        const groupRef = spec.adSet.ref === null ? null : idRef(spec.adSet.ref, 'Ad set');
        const campaignRef = spec.campaign.ref !== null ? idRef(spec.campaign.ref, 'campaign') : groupRef === null ? null : (await placeOf(access, cid, 'ad-set', groupRef)).campaign;
        const campaignName = `customers/${cid}/campaigns/${campaignRef ?? '-2'}`;
        const groupName = `customers/${cid}/adGroups/${groupRef ?? '-3'}`;
        const ops: Record<string, unknown>[] = [];
        if (campaignRef === null) {
          if (spec.budget.kind !== 'daily') throw refuse(`${LABEL} takes a daily budget only; set the Ad campaign's budget per day.`);
          const budgetName = `customers/${cid}/campaignBudgets/-1`;
          const start = startOf(spec.startsAt, timeZone, now());
          ops.push({
            campaignBudgetOperation: {
              create: { resourceName: budgetName, name: `${cut(spec.campaign.name, 200)} (${keyValue(spec.campaign.key).slice(-12)})`, amountMicros: spec.budget.amountMicros, deliveryMethod: 'STANDARD', explicitlyShared: false },
            },
          });
          ops.push({
            campaignOperation: {
              create: {
                resourceName: campaignName,
                name: spec.campaign.name,
                status: paused ? 'PAUSED' : 'ENABLED',
                advertisingChannelType: 'SEARCH',
                campaignBudget: budgetName,
                ...biddingOperation(spec.campaign.bidding).fields,
                networkSettings: { targetGoogleSearch: true, targetSearchNetwork: true, targetContentNetwork: false, targetPartnerSearchNetwork: false },
                containsEuPoliticalAdvertising: 'DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING',
                urlCustomParameters: params({ [KEY]: keyValue(spec.campaign.key), [GOAL]: spec.objective }),
                ...(start === null ? {} : { startDateTime: start }),
                ...(spec.endsAt === null ? {} : { endDateTime: endOf(spec.endsAt, timeZone) }),
              },
            },
          });
          for (const { text, matchType } of keywordCriteria(spec.campaign.negativeKeywords ?? [])) {
            ops.push({ campaignCriterionOperation: { create: { campaign: campaignName, negative: true, keyword: { text, matchType: matchType.toUpperCase() } } } });
          }
          const places = new Map<string, boolean>();
          for (const location of await locationsOf(access, cid, spec.targeting?.countries ?? [])) places.set(location, false);
          for (const place of spec.targeting?.places ?? []) places.set(placeResource(place.ref), place.exclude === true);
          for (const [geoTargetConstant, negative] of places) ops.push({ campaignCriterionOperation: { create: { campaign: campaignName, location: { geoTargetConstant }, ...(negative ? { negative: true } : {}) } } });
        }
        if (groupRef === null) {
          const audience = spec.audienceRef === null ? null : idRef(spec.audienceRef, 'audience');
          ops.push({
            adGroupOperation: {
              create: {
                resourceName: groupName,
                campaign: campaignName,
                name: spec.adSet.name,
                status: paused && campaignRef !== null ? 'PAUSED' : 'ENABLED',
                type: 'SEARCH_STANDARD',
                ...(spec.campaign.bidding?.strategy === 'manual_cpc' && spec.adSet.cpcBidMicros != null ? { cpcBidMicros: spec.adSet.cpcBidMicros } : {}),
                urlCustomParameters: params({ [KEY]: keyValue(spec.adSet.key) }),
                ...(audience === null ? {} : { targetingSetting: { targetRestrictions: [{ targetingDimension: 'AUDIENCE', bidOnly: false }] } }),
              },
            },
          });
          for (const { text, matchType, negative } of keywordCriteria(spec.targeting?.keywords ?? [])) {
            ops.push({ adGroupCriterionOperation: { create: { adGroup: groupName, status: 'ENABLED', negative, keyword: { text, matchType: matchType.toUpperCase() } } } });
          }
          if (audience !== null) ops.push({ adGroupCriterionOperation: { create: { adGroup: groupName, status: 'ENABLED', userList: { userList: `customers/${cid}/userLists/${audience}` } } } });
          const genders = spec.targeting?.genders ?? [];
          const leftOut = genders.includes('male') === genders.includes('female') ? null : genders.includes('male') ? 'FEMALE' : 'MALE';
          if (leftOut !== null) ops.push({ adGroupCriterionOperation: { create: { adGroup: groupName, negative: true, gender: { type: leftOut } } } });
        }
        if (spec.leadForm || spec.leadFormRef) {
          if (spec.leadForm && spec.leadFormRef) throw refuse('Choose an existing Google lead form or create a new one.');
          const asset = `customers/${cid}/assets/${spec.leadFormRef ? idRef(spec.leadFormRef, 'asset') : '-4'}`;
          if (spec.leadForm) ops.push({ assetOperation: { create: { resourceName: asset, name: spec.leadForm.name, leadFormAsset: leadAsset(spec.leadForm, spec.leadWebhook) } } });
          const linked = campaignRef && spec.leadFormRef
            ? await search(access, cid, `SELECT campaign_asset.asset FROM campaign_asset WHERE campaign_asset.campaign = '${campaignName}' AND campaign_asset.asset = '${asset}' AND campaign_asset.field_type = 'LEAD_FORM' AND campaign_asset.status = 'ENABLED'`, 'checking the campaign lead form')
            : [];
          if (linked.length === 0) ops.push({ campaignAssetOperation: { create: { campaign: campaignName, asset, fieldType: 'LEAD_FORM' } } });
        }
        const adPaused = paused && groupRef !== null;
        ops.push({ adGroupAdOperation: { create: { adGroup: groupName, status: adPaused ? 'PAUSED' : 'ENABLED', ad: { ...ad, urlCustomParameters: params({ [KEY]: keyValue(spec.key), [AD_NAME]: nameValue(spec.name) }) } } } });
        const answers = await mutate(access, cid, ops, 'the ad');
        const named = (field: string) => answers.map((a) => str(obj(a[field])['resourceName'])).find((r) => r !== undefined);
        const leadFormRef = spec.leadForm ? lastId(named('assetResult')) : spec.leadFormRef ?? null;
        const madeCampaign = campaignRef ?? lastId(named('campaignResult'));
        const madeGroup = groupRef ?? lastId(named('adGroupResult'));
        const ref = adRefOfName(named('adGroupAdResult'));
        if (leadFormRef === undefined || madeCampaign === undefined || madeGroup === undefined || ref === undefined) throw new Trouble('unavailable', `${LABEL} made the ad but did not answer its id; publish it again to take it up (nothing is sent twice).`);
        let status: AdDelivery = adPaused ? 'paused' : 'in-review';
        let reason: string | null = null;
        try {
          const row = (
            await search(
              access,
              cid,
              `SELECT ad_group_ad.status, ad_group_ad.policy_summary.approval_status, ad_group_ad.policy_summary.policy_topic_entries FROM ad_group_ad WHERE ad_group_ad.resource_name = 'customers/${cid}/adGroupAds/${ref}'`,
              "reading the ad's review",
            )
          )[0];
          const a = obj(row?.['adGroupAd']);
          const summary = obj(a['policySummary']);
          const approval = str(summary['approvalStatus']) ?? '';
          status = adDelivery(str(a['status']) ?? (adPaused ? 'PAUSED' : 'ENABLED'), approval);
          reason = adReason(status, approval, summary);
        } catch {
        }
        return { ok: true, ref, status, reason, leadFormRef, campaignRef: madeCampaign, adSetRef: madeGroup };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async update(token, accountRef, ref, change, level = 'ad') {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        if (change.budget !== undefined && change.budget.kind !== 'daily') throw refuse(`${LABEL} takes a daily budget only; set the budget per day.`);
        const ops: Record<string, unknown>[] = [];
        const campaignWide = change.budget !== undefined || change.endsAt !== undefined;
        const adName = level === 'ad' && change.name !== undefined;
        const where = campaignWide || adName ? await placeOf(access, cid, level, ref) : null;
        const campaignId = level === 'campaign' ? idRef(ref, 'campaign') : where?.campaign;
        const campaign: Record<string, unknown> = {};
        const campaignMask: string[] = [];
        if (level === 'campaign' && change.name !== undefined) {
          campaign['name'] = change.name;
          campaignMask.push('name');
        }
        if (level === 'campaign' && change.bidding) {
          const { fields, mask } = biddingOperation(change.bidding);
          Object.assign(campaign, fields);
          campaignMask.push(mask);
        }
        let kept: { endsAt?: string | null; bidding?: NetworkBidding } | undefined;
        if (change.endsAt !== undefined) {
          const zone = (await customerOf(access, cid)).timeZone;
          if (change.endsAt !== null) campaign['endDateTime'] = endOf(change.endsAt, zone);
          kept = { endsAt: change.endsAt === null ? null : instantOf(endOf(change.endsAt, zone), zone) };
          campaignMask.push('end_date_time');
        }
        if (campaignMask.length > 0 && campaignId !== undefined) ops.push({ campaignOperation: { update: { resourceName: `customers/${cid}/campaigns/${campaignId}`, ...campaign }, updateMask: campaignMask.join(',') } });
        if (change.budget !== undefined) {
          if (where?.budget === undefined) throw refuse(`${LABEL} holds no budget for this campaign.`);
          ops.push({ campaignBudgetOperation: { update: { resourceName: where.budget, amountMicros: change.budget.amountMicros }, updateMask: 'amount_micros' } });
        }
        if (level === 'ad-set' && (change.name !== undefined || change.cpcBidMicros !== undefined)) {
          const update = { resourceName: `customers/${cid}/adGroups/${idRef(ref, 'Ad set')}`, name: change.name, cpcBidMicros: change.cpcBidMicros ?? undefined };
          const mask = [change.name !== undefined && 'name', change.cpcBidMicros !== undefined && 'cpc_bid_micros'].filter(Boolean);
          ops.push({ adGroupOperation: { update, updateMask: mask.join(',') } });
        }
        if (level === 'ad' && (change.name !== undefined || change.creatives !== undefined)) {
          const update: Record<string, unknown> = { resourceName: `customers/${cid}/ads/${adRef(ref).ad}` };
          const mask: string[] = [];
          if (change.creatives !== undefined) {
            Object.assign(update, adBody(creativeOf(change.creatives)));
            mask.push('final_urls', 'responsive_search_ad.headlines', 'responsive_search_ad.descriptions');
          }
          if (change.name !== undefined) {
            update['urlCustomParameters'] = [...(where?.adParams ?? []).filter((p) => p.key.toLowerCase() !== AD_NAME), { key: AD_NAME, value: nameValue(change.name) }];
            mask.push('url_custom_parameters');
          }
          ops.push({ adOperation: { update, updateMask: mask.join(',') } });
        }
        if (ops.length > 0) await mutate(access, cid, ops, 'the change');
        if (change.bidding && campaignId !== undefined) {
          const [row] = await search(access, cid, `SELECT ${BIDDING_FIELDS} FROM campaign WHERE campaign.id = ${campaignId}`, 'reading the bidding strategy');
          if (!row) throw refuse('Google Ads did not return the updated campaign.');
          kept = { ...kept, bidding: campaignBidding(row) };
        }
        return kept === undefined ? { ok: true } : { ok: true, kept };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async setStatus(token, accountRef, ref, status, level = 'ad') {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const to = status === 'active' ? 'ENABLED' : 'PAUSED';
        const op =
          level === 'campaign'
            ? { campaignOperation: { update: { resourceName: `customers/${cid}/campaigns/${idRef(ref, 'campaign')}`, status: to }, updateMask: 'status' } }
            : level === 'ad-set'
              ? { adGroupOperation: { update: { resourceName: `customers/${cid}/adGroups/${idRef(ref, 'Ad set')}`, status: to }, updateMask: 'status' } }
              : { adGroupAdOperation: { update: { resourceName: `customers/${cid}/adGroupAds/${adResource(ref)}`, status: to }, updateMask: 'status' } };
        await mutate(access, cid, [op], status === 'active' ? 'resuming it' : 'pausing it');
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async remove(token, accountRef, ref, level = 'ad') {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const resource = level === 'campaign' ? `customers/${cid}/campaigns/${idRef(ref, 'campaign')}` : level === 'ad-set' ? `customers/${cid}/adGroups/${idRef(ref, 'Ad set')}` : `customers/${cid}/adGroupAds/${adResource(ref)}`;
        const from = level === 'campaign' ? 'campaign' : level === 'ad-set' ? 'ad_group' : 'ad_group_ad';
        const fields = level === 'campaign' ? 'campaign.status' : level === 'ad-set' ? 'ad_group.status, campaign.status' : 'ad_group_ad.status, ad_group.status, campaign.status';
        const [row] = await search(access, cid, `SELECT ${fields} FROM ${from} WHERE ${from}.resource_name = '${resource}'`, 'reading it before removing it');
        if (row === undefined || [row['campaign'], row['adGroup'], row['adGroupAd']].some((r) => str(obj(r)['status']) === 'REMOVED')) return { ok: true };
        const op = level === 'campaign' ? { campaignOperation: { remove: resource } } : level === 'ad-set' ? { adGroupOperation: { remove: resource } } : { adGroupAdOperation: { remove: resource } };
        await mutate(access, cid, [op], 'removing it');
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async removeAudience(token, accountRef, ref, made) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const id = idRef(ref, 'audience');
        if (made === 'people') {
          const answer = await http({ method: 'DELETE', url: `${DATA_MANAGER}/accountTypes/GOOGLE_ADS/accounts/${cid}/userLists/${id}`, headers: managerHeaders(access, cid), timeoutMs: 30_000 });
          if (answer.status === 404 || (answer.status >= 200 && answer.status < 300)) return { ok: true };
          throw failure(answer, 'removing the audience');
        }
        const resource = `customers/${cid}/userLists/${id}`;
        const found = await search(access, cid, `SELECT user_list.id FROM user_list WHERE user_list.resource_name = '${resource}'`, 'reading the audience');
        if (found.length > 0) await mutate(access, cid, [{ userListOperation: { remove: resource } }], 'removing the audience');
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async searchTargeting(token, accountRef, kind, query) {
      try {
        if (kind !== 'places') return { ok: true, results: [] };
        const access = await accessOf(token);
        customerId(accountRef);
        const body = await call(
          { method: 'POST', url: `${base}/geoTargetConstants:suggest`, headers: { authorization: `Bearer ${access}` }, json: { locale: 'en', locationNames: { names: [cut(query.trim(), 100)] } }, timeoutMs: 30_000 },
          'the places search',
        );
        const results: { ref: string; name: string; kind: string | null; detail: string | null }[] = [];
        const suggestions: unknown[] = Array.isArray(body['geoTargetConstantSuggestions']) ? body['geoTargetConstantSuggestions'] : [];
        for (const s of suggestions) {
          const g = obj(obj(s)['geoTargetConstant']);
          const ref = str(g['resourceName']);
          const name = str(g['name']);
          if (ref === undefined || name === undefined || (str(g['status']) ?? 'ENABLED') !== 'ENABLED' || results.some((r) => r.ref === ref)) continue;
          results.push({ ref, name, kind: str(g['targetType']) ?? null, detail: str(g['canonicalName']) ?? null });
        }
        return { ok: true, results };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async ads(token, accountRef, since, formsSyncedAt) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const { currency, timeZone } = await customerOf(access, cid);
        const listed = await changesOf(access, cid, timeZone);
        if (since !== undefined && listed !== null && !changedSince(listed, since)) return { ok: true, unchanged: true, ads: [], campaigns: [], adSets: [] };
        const changes = listed ?? new Map<string, string>();
        const today = dateOf(now(), timeZone);
        const from = addDays(today, -(DAYS - 1));
        const [campaignRows, groupRows, adRows, dayRows, campaignKeywords, groupKeywords] = await Promise.all([
          search(
            access,
            cid,
            `SELECT campaign.id, campaign.name, campaign.advertising_channel_type, campaign.status, campaign.serving_status, ${BIDDING_FIELDS}, campaign.start_date_time, campaign.end_date_time, campaign.url_custom_parameters, campaign.campaign_budget, campaign_budget.amount_micros, campaign_budget.total_amount_micros, campaign_budget.period FROM campaign WHERE campaign.advertising_channel_type IN ('SEARCH', 'DISPLAY', 'LOCAL_SERVICES')`,
            "reading the account's campaigns",
          ),
          search(access, cid, `SELECT campaign.id, ad_group.id, ad_group.name, ad_group.status, ad_group.cpc_bid_micros, ad_group.url_custom_parameters FROM ad_group WHERE ${CHANNELS}`, "reading the account's ad groups"),
          search(
            access,
            cid,
            `SELECT ad_group.id, ad_group_ad.ad.id, ad_group_ad.status, ad_group_ad.policy_summary.approval_status, ad_group_ad.policy_summary.policy_topic_entries, ad_group_ad.ad.url_custom_parameters, ad_group_ad.ad.name, ad_group_ad.ad.responsive_search_ad.headlines FROM ad_group_ad WHERE ${CHANNELS}`,
            "reading the account's ads",
          ),
          search(
            access,
            cid,
            `SELECT ad_group.id, ad_group_ad.ad.id, segments.date, metrics.cost_micros, metrics.impressions, metrics.clicks, metrics.conversions FROM ad_group_ad WHERE segments.date BETWEEN '${from}' AND '${today}' AND ${CHANNELS}`,
            "reading the ads' figures",
          ),
          keywordsOf(access, cid, 'campaign'),
          keywordsOf(access, cid, 'ad_group'),
        ]);

        const refOfRow = (r: Record<string, unknown>): { group: string; ref: string } | undefined => {
          const group = digits(obj(r['adGroup'])['id']);
          const ad = digits(obj(obj(r['adGroupAd'])['ad'])['id']);
          return group === undefined || ad === undefined ? undefined : { group, ref: `${group}~${ad}` };
        };
        const days = new Map<string, Map<string, AdDay>>();
        for (const r of dayRows) {
          const at = refOfRow(r);
          const day = str(obj(r['segments'])['date']);
          if (at === undefined || day === undefined) continue;
          const m = obj(r['metrics']);
          const clicks = num(m['clicks']) ?? 0;
          const conversions = num(m['conversions']) ?? 0;
          const byDay = days.get(at.ref) ?? new Map<string, AdDay>();
          const was = byDay.get(day);
          byDay.set(day, {
            day,
            spendMicros: (was?.spendMicros ?? 0) + (num(m['costMicros']) ?? 0),
            impressions: (was?.impressions ?? 0) + (num(m['impressions']) ?? 0),
            clicks: (was?.clicks ?? 0) + clicks,
            results: (was?.results ?? 0) + clicks,
            leads: (was?.leads ?? 0) + conversions,
            conversions: (was?.conversions ?? 0) + conversions,
          });
          days.set(at.ref, byDay);
        }

        const campaigns = new Map<string, { net: NetworkCampaign; removed: boolean; startsAt: string; endsAt: string | null; resource: string }>();
        let hasLocalServices = false;
        for (const r of campaignRows) {
          const c = obj(r['campaign']);
          if (c['advertisingChannelType'] === 'LOCAL_SERVICES') {
            if (c['status'] !== 'REMOVED') hasLocalServices = true;
            continue;
          }
          const id = digits(c['id']);
          if (id === undefined) continue;
          const p = paramsOf(c['urlCustomParameters']);
          const goal = p.get(GOAL);
          const status = str(c['status']) ?? '';
          const delivery = campaignDelivery(status, str(c['servingStatus']) ?? '');
          const resource = `customers/${cid}/campaigns/${id}`;
          const end = str(c['endDateTime']);
          campaigns.set(id, {
            resource,
            removed: status === 'REMOVED',
            startsAt: instantOf(str(c['startDateTime']), timeZone) ?? NEVER,
            endsAt: end?.startsWith('2037-12-3') === true ? null : instantOf(end, timeZone),
            net: {
              ref: id,
              bidding: campaignBidding(r),
              negativeKeywords: (campaignKeywords.get(id) ?? []).map(({ text, matchType }) => ({ text, matchType })),
              key: keyOf(p),
              name: str(c['name']) ?? '',
              objective: goal !== undefined && (OBJECTIVES as readonly string[]).includes(goal) ? goal : 'traffic',
              status: delivery,
              reason: delivery === 'ended' && status !== 'REMOVED' ? 'Its end date passed.' : null,
              budget: budgetOf(obj(r['campaignBudget']), currency),
              updatedAt: laterOf(changes.get(resource), changes.get(str(c['campaignBudget']) ?? '')),
            },
          });
        }
        const groups = new Map<string, { net: NetworkAdSet; removed: boolean }>();
        for (const r of groupRows) {
          const g = obj(r['adGroup']);
          const id = digits(g['id']);
          const campaignRef = digits(obj(r['campaign'])['id']);
          const campaign = campaignRef === undefined ? undefined : campaigns.get(campaignRef);
          if (id === undefined || campaignRef === undefined || campaign === undefined) continue;
          const status = str(g['status']) ?? '';
          groups.set(id, {
            removed: status === 'REMOVED' || campaign.removed,
            net: {
              ref: id,
              key: keyOf(paramsOf(g['urlCustomParameters'])),
              campaignRef,
              cpcBidMicros: num(g['cpcBidMicros']) || null,
              keywords: groupKeywords.get(id) ?? [],
              name: str(g['name']) ?? '',
              status: campaign.removed ? 'ended' : groupDelivery(status),
              reason: null,
              startsAt: campaign.startsAt,
              endsAt: campaign.endsAt,
              updatedAt: laterOf(changes.get(`customers/${cid}/adGroups/${id}`), changes.get(campaign.resource)),
            },
          });
        }

        const readForms = adRows.length > 0 && (!formsSyncedAt || !listed || now() - Date.parse(formsSyncedAt) > 28 * 86_400_000 || changedSince(listed, formsSyncedAt));
        const forms = readForms ? campaignForms(await search(access, cid, CAMPAIGN_FORMS, 'reading campaign lead forms')) : null;
        const ads: NetworkAd[] = [];
        const keptGroups = new Set<string>();
        for (const r of adRows) {
          const at = refOfRow(r);
          const group = at === undefined ? undefined : groups.get(at.group);
          const campaign = group === undefined ? undefined : campaigns.get(group.net.campaignRef);
          if (at === undefined || group === undefined || campaign === undefined) continue;
          const a = obj(r['adGroupAd']);
          const ad = obj(a['ad']);
          const p = paramsOf(ad['urlCustomParameters']);
          const key = keyOf(p);
          const status = str(a['status']) ?? '';
          if (key === null && (status === 'REMOVED' || group.removed) && !days.has(at.ref)) continue;
          const summary = obj(a['policySummary']);
          const approval = str(summary['approvalStatus']) ?? '';
          const delivery = group.removed ? 'ended' : adDelivery(status, approval);
          const given = obj(ad['responsiveSearchAd'])['headlines'];
          const headlines: unknown[] = Array.isArray(given) ? given : [];
          const headline = str(obj(headlines[0])['text']);
          keptGroups.add(at.group);
          ads.push({
            ref: at.ref,
            key,
            name: nameOf(p) ?? str(ad['name']) ?? headline ?? `Ad ${at.ref.split('~')[1] ?? at.ref}`,
            objective: campaign.net.objective,
            status: delivery,
            reason: adReason(delivery, approval, summary),
            budget: campaign.net.budget ?? { kind: 'daily', amountMicros: 0, currency: 'USD' },
            startsAt: group.net.startsAt,
            endsAt: group.net.endsAt,
            updatedAt: changes.get(`customers/${cid}/adGroupAds/${at.ref}`) ?? NEVER,
            days: [...(days.get(at.ref)?.values() ?? [])].sort((x, y) => (x.day < y.day ? -1 : 1)),
            leadFormRef: forms?.get(campaign.resource)?.ref ?? null,
            ...(forms ? { leadForm: forms.get(campaign.resource)?.form ?? null } : {}),
            adSetRef: at.group,
          });
        }
        const adSets = [...groups.values()].filter((g) => !g.removed || g.net.key !== null || keptGroups.has(g.net.ref)).map((g) => g.net);
        const keptCampaigns = new Set(adSets.map((s) => s.campaignRef));
        const kept = [...campaigns.values()].filter((c) => !c.removed || c.net.key !== null || keptCampaigns.has(c.net.ref)).map((c) => c.net);
        return { ok: true, ads, campaigns: kept, adSets, hasLocalServices };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async clicks(token, accountRef, clickIds) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const { timeZone } = await customerOf(access, cid);
        const asked = [...new Set(clickIds)].filter((id) => /^[A-Za-z0-9_-]{1,200}$/.test(id));
        const found = new Map<string, string>();
        const today = dateOf(now(), timeZone);
        for (let back = 0; back < CLICK_DAYS; back++) {
          const day = addDays(today, -back);
          const left = asked.filter((id) => !found.has(id));
          for (let at = 0; at < left.length; at += 200) {
            const chunk = left.slice(at, at + 200);
            const rows = await search(
              access,
              cid,
              `SELECT click_view.gclid, click_view.ad_group_ad FROM click_view WHERE segments.date = '${day}' AND click_view.gclid IN (${chunk.map((id) => `'${id}'`).join(', ')})`,
              'reading the clicks',
            );
            for (const r of rows) {
              const v = obj(r['clickView']);
              const gclid = str(v['gclid']);
              const ref = adRefOfName(str(v['adGroupAd']));
              if (gclid !== undefined && ref !== undefined) found.set(gclid, ref);
            }
          }
        }
        return { ok: true, ads: Object.fromEntries(found) };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async createAudience(token, accountRef, name, people) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const made = await call(
          {
            method: 'POST',
            url: `${DATA_MANAGER}/accountTypes/GOOGLE_ADS/accounts/${cid}/userLists`,
            headers: managerHeaders(access, cid),
            json: {
              displayName: cut(name, 250),
              description: 'Made from a smart list; its people are sent again each day.',
              membershipStatus: 'OPEN',
              membershipDuration: MEMBERSHIP,
              ingestedUserListInfo: { uploadKeyTypes: ['CONTACT_ID'], contactIdInfo: { dataSourceType: 'DATA_SOURCE_TYPE_FIRST_PARTY' } },
            },
            timeoutMs: 30_000,
          },
          'the audience',
        );
        const ref = digits(made['id']) ?? lastId(str(made['name']));
        if (ref === undefined) throw new Trouble('unavailable', `${LABEL} made no audience list.`);
        try {
          await ingest(access, cid, ref, people);
        } catch (error) {
          await http({ method: 'DELETE', url: `${DATA_MANAGER}/accountTypes/GOOGLE_ADS/accounts/${cid}/userLists/${ref}`, headers: managerHeaders(access, cid), timeoutMs: 15_000 }).catch(() => undefined);
          throw error;
        }
        return { ok: true, ref };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async datasets(token, accountRef) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const rows = await search(
          access,
          cid,
          `SELECT conversion_action.id, conversion_action.name, conversion_action.type FROM conversion_action WHERE conversion_action.status = 'ENABLED' AND conversion_action.type IN (${DATASET_TYPES.map((t) => `'${t}'`).join(', ')}) ORDER BY conversion_action.id`,
          "reading the account's conversion actions",
        );
        const datasets: { ref: string; name: string; kind: string | null }[] = [];
        for (const r of rows) {
          const a = obj(r['conversionAction']);
          const ref = digits(a['id']);
          const type = str(a['type']);
          if (ref !== undefined) datasets.push({ ref, name: str(a['name']) ?? `Conversion action ${ref}`, kind: type === undefined ? null : type.toLowerCase().replace(/_/g, '-') });
        }
        return { ok: true, datasets };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async createSourceAudience(token, accountRef, name, source) {
      try {
        if (source.kind === 'page') return { ok: false, reason: `${LABEL} has no page people engage with: make the audience from those who triggered a conversion action (website) instead.` };
        if (source.kind === 'lead-form') return { ok: false, reason: `${LABEL} does not support audiences from lead form engagement here: make the audience from those who triggered a conversion action (website) instead.` };
        if (!Number.isInteger(source.days) || source.days < 1 || source.days > LIST_DAYS) return { ok: false, reason: `${LABEL} keeps people in an audience for 1 to ${LIST_DAYS} days.` };
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const action = idRef(source.ref, 'conversion action');
        const made = await mutate(
          access,
          cid,
          [
            {
              userListOperation: {
                create: {
                  name: cut(name, 250),
                  description: 'Those who triggered a conversion action of the website.',
                  membershipStatus: 'OPEN',
                  membershipLifeSpan: source.days,
                  basicUserList: { actions: [{ conversionAction: `customers/${cid}/conversionActions/${action}` }] },
                },
              },
            },
          ],
          'making the audience',
        );
        const ref = lastId(str(obj(made[0]?.['userListResult'])['resourceName']));
        if (ref === undefined) throw new Trouble('unavailable', `${LABEL} made no audience list.`);
        return { ok: true, ref };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async replaceAudience(token, accountRef, ref, people) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        await ingest(access, cid, idRef(ref, 'audience'), people);
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async sendConversion(token, accountRef, event) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const ids = identifiersOf(event.person);
        if (event.clickId === null && ids.length === 0) return { ok: false, reason: `${LABEL} needs the ad click (gclid) or the person's email or phone for a conversion; this one has neither.` };
        const at = Date.parse(event.at);
        if (!Number.isFinite(at)) return { ok: false, reason: `${LABEL} needs the conversion's time as a date and time.` };
        const action = event.datasetRef !== undefined ? idRef(event.datasetRef, 'conversion action') : await conversionAction(access, cid);
        const currency = event.currency ?? (await customerOf(access, cid)).currency;
        const reply = await call(
          {
            method: 'POST',
            url: `${DATA_MANAGER}/events:ingest`,
            headers: { authorization: `Bearer ${access}` },
            json: {
              destinations: [destinationOf(cid, action)],
              encoding: 'HEX',
              consent: CONSENT,
              events: [
                {
                  ...(event.clickId === null ? {} : { adIdentifiers: { gclid: event.clickId } }),
                  eventTimestamp: new Date(at).toISOString(),
                  transactionId: event.eventId,
                  eventSource: 'WEB',
                  ...(event.valueMicros === null ? {} : { conversionValue: event.valueMicros / 1_000_000, currency }),
                  ...(ids.length === 0 ? {} : { userData: { userIdentifiers: ids } }),
                },
              ],
            },
            timeoutMs: 30_000,
          },
          'the conversion',
        );
        const trace = str(reply['requestId']);
        return trace === undefined ? { ok: true } : { ok: true, trace };
      } catch (error) {
        if (error instanceof Trouble && error.kind === 'refused' && event.datasetRef === undefined) actions.clear();
        const refusal = refusalOf(error, LABEL);
        const later = error instanceof Unreached || (error instanceof Trouble && (error.kind === 'unavailable' || error.kind === 'throttled'));
        return later ? { ...refusal, retry: true as const } : refusal;
      }
    },

    leads: (token, accountRef, formRef) => readSubmissions(token, accountRef, { formRef }),
    accountFormLeads: (token, accountRef, since) => readSubmissions(token, accountRef, since ? { since } : {}),

    async localServicesLeads(token, accountRef) {
      try {
        const access = await accessOf(token);
        const cid = customerId(accountRef);
        const rows = await search(access, cid, LOCAL_LEADS, 'reading Local Services leads');
        if (rows.length === 0) return { ok: true, leads: [] };
        const conversations = await search(access, cid, CONVERSATIONS, 'reading Local Services conversations');
        const { timeZone } = await customerOf(access, cid);
        return { ok: true, leads: localLeads(rows, conversations, (at) => instantOf(at, timeZone)) };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },
  };
}
