// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { HttpAnswer } from './fakes-http.ts';

type Row = Record<string, unknown>;
interface Operation { create: Row }
const resources = {
  campaignBudget: 'campaignBudgets', campaign: 'campaigns', adGroup: 'adGroups', adGroupAd: 'adGroupAds',
  asset: 'assets', campaignAsset: 'campaignAssets', campaignCriterion: 'campaignCriteria', adGroupCriterion: 'adGroupCriteria',
} as const;

export function fakeGoogleAds() {
  const accounts = new Map<string, Map<string, Row[]>>();
  const mutates: { account: string; body: unknown }[] = [];
  let seq = 100;
  function rows(account: string, resource: string): Row[] {
    const data = accounts.get(account) ?? new Map<string, Row[]>();
    accounts.set(account, data);
    const list = data.get(resource) ?? [];
    data.set(resource, list);
    return list;
  }

  async function serve(request: Request, owner: { ref: string; name: string } | undefined, refusal: string | null): Promise<HttpAnswer> {
    if (!owner) return { status: 401, body: { error: { message: 'Invalid token' } } };
    const path = new URL(request.url).pathname;
    const customer = `customers/${owner.ref}`;
    if (path === '/v26/customers:listAccessibleCustomers') return { status: 200, body: { resourceNames: [customer] } };
    if (!path.startsWith(`/v26/${customer}/`)) return { status: 403, body: { error: { message: 'Wrong customer' } } };
    const body = await request.json() as { query?: string; mutateOperations?: Record<string, Operation>[] };
    if (path.endsWith(':search')) {
      const resource = /\bFROM (\w+)/i.exec(body.query ?? '')?.[1] ?? '';
      let results = resource === 'customer' ? [{ customer: { id: owner.ref, descriptiveName: owner.name, currencyCode: 'USD', timeZone: 'America/New_York' } }] : rows(owner.ref, resource);
      const one = /\bcampaign\.id = (\d+)/.exec(body.query ?? '')?.[1];
      if (one && resource.startsWith('campaign')) results = results.filter((row) => (row['campaign'] as Row)['id'] === one);
      if (resource === 'campaign_asset') {
        const campaign = /campaign_asset\.campaign = '([^']+)'/.exec(body.query ?? '')?.[1];
        const asset = /campaign_asset\.asset = '([^']+)'/.exec(body.query ?? '')?.[1];
        results = results.filter((row) => {
          const link = row['campaignAsset'] as Row;
          return link['status'] !== 'REMOVED' && (!campaign || link['campaign'] === campaign) && (!asset || link['asset'] === asset);
        });
      }
      return { status: 200, body: { results } };
    }
    if (!path.endsWith(':mutate')) return { status: 404, body: {} };
    mutates.push({ account: owner.ref, body });
    if (refusal) return { status: 400, body: { error: { message: 'Request failed', details: [{ errors: [{ message: refusal }] }] } } };
    const ids = new Map<string, string>();
    const responses: Row[] = [];
    for (const op of body.mutateOperations ?? []) {
      const [kind, operation] = Object.entries(op)[0] ?? [];
      const type = kind?.replace(/Operation$/, '') as keyof typeof resources;
      if (!operation?.create || !resources[type]) throw new Error(`Unknown fake Google Ads operation: ${kind}`);
      const original = operation.create;
      const id = String(++seq);
      const resolve = (v: unknown) => ids.get(String(v)) ?? String(v);
      const groupId = resolve(original['adGroup']).split('/').pop();
      const resourceName = `${customer}/${resources[type]}/${type === 'adGroupAd' ? `${groupId}~` : ''}${id}`;
      if (typeof original['resourceName'] === 'string') ids.set(original['resourceName'], resourceName);
      const made = { ...original, resourceName, id };
      if (type === 'campaign') rows(owner.ref, 'campaign').push({ campaign: made });
      if (type === 'adGroup') rows(owner.ref, 'ad_group').push({ campaign: { id: resolve(original['campaign']).split('/').pop() }, adGroup: made });
      if (type === 'adGroupAd') rows(owner.ref, 'ad_group_ad').push({ adGroup: { id: groupId }, adGroupAd: { ...made, ad: { ...original['ad'] as Row, id } } });
      if (type === 'campaignCriterion' && original['location']) rows(owner.ref, 'campaign_criterion').push({ campaign: { id: resolve(original['campaign']).split('/').pop() }, campaignCriterion: made });
      if (type === 'asset') rows(owner.ref, 'asset').push({ asset: made });
      if (type === 'campaignAsset') {
        const asset = rows(owner.ref, 'asset').map((r) => r['asset'] as Row).find((a) => a['resourceName'] === resolve(original['asset']));
        rows(owner.ref, 'campaign_asset').push({ campaignAsset: { ...made, campaign: resolve(original['campaign']), asset: resolve(original['asset']) }, asset });
      }
      responses.push({ [`${type}Result`]: { resourceName } });
    }
    return { status: 200, body: { mutateOperationResponses: responses } };
  }
  return { rows, mutates, serve, reset() { accounts.clear(); mutates.length = 0; } };
}
