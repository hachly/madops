// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface CameFrom {
  source?: string;
  campaign?: string;
  landing?: string;
}

export interface CameFromSearch extends CameFrom {
  utm_source?: string;
  utm_campaign?: string;
}

const KEPT = 200;

function referrerHost(): string | undefined {
  try {
    const host = new URL(document.referrer).hostname.replace(/^www\./, '');
    const here = window.location.hostname;
    return host === here || here.endsWith(`.${host}`) ? undefined : host;
  } catch {
    return undefined;
  }
}

export function cameFrom(search: CameFromSearch, returning: boolean): CameFrom | undefined {
  const found = {
    source: search.source ?? search.utm_source ?? (returning ? undefined : referrerHost()),
    campaign: search.campaign ?? search.utm_campaign,
    landing: search.landing,
  };
  const given = Object.entries(found).flatMap(([key, value]) => {
    const kept = value?.slice(0, KEPT).replace(/\p{C}/gu, '');
    return kept ? [[key, kept]] : [];
  });
  return given.length > 0 ? (Object.fromEntries(given) as CameFrom) : undefined;
}
