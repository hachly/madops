// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { emailsIn, phoneOf, splitName, tidyLine, type Person } from '../extract.ts';
import type { Seen } from '../read-page.ts';
import { readAny } from './any.ts';
import { facebook } from './facebook.ts';
import { github } from './github.ts';
import { googleMaps } from './google-maps.ts';
import { instagram } from './instagram.ts';
import { linkedin } from './linkedin.ts';
import type { Profile, Site, Told } from './site.ts';
import { x } from './x.ts';
import { yelp } from './yelp.ts';

const SITES: Site[] = [linkedin, x, googleMaps, instagram, facebook, github, yelp];

export interface OnPage {
  person: Person;
  profile: Profile | null;
  unsure: boolean;
}

function siteAt(address: string): { site: Site; profile: Profile } | null {
  if (!/^https?:/i.test(address) || !URL.canParse(address)) return null;
  const at = new URL(address);
  for (const site of SITES) {
    const profile = site.profile(at);
    if (profile && profile.handle.value.length <= 300 && profile.link.length <= 290) return { site, profile };
  }
  return null;
}

export const looksFor = (address: string): Record<string, string> => siteAt(address)?.site.looks ?? {};

export function onPage(seen: Seen): OnPage | null {
  const at = siteAt(seen.address);
  try {
    const told = at ? at.site.read(seen, at.profile) : readAny(seen);
    if (told) return { person: checked(told), profile: at?.profile ?? null, unsure: told.unsure ?? false };
  } catch {
  }
  return null;
}

function linkOf(value: string): string {
  const address = value.trim();
  if (!address) return '';
  const whole = /^[a-z][a-z\d+.-]*:/i.test(address) ? address : `https://${address}`;
  if (!URL.canParse(whole)) return '';
  const { protocol, href, username, hostname } = new URL(whole);
  return /^https?:$/.test(protocol) && !username && hostname.includes('.') && href.length <= 290 ? href : '';
}

const decoded = (link: string): string => {
  const value = link.replace(/^(?:mailto|tel):/i, '').split('?')[0] ?? '';
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
};

function checked(told: Told): Person {
  const name = tidyLine(told.name, 200);
  return {
    ...(told.business ? { firstName: name, lastName: '' } : splitName(name)),
    business: told.business,
    emails: emailsIn((told.emails ?? []).map(decoded).join('\n')),
    phones: [...new Set((told.phones ?? []).flatMap((phone) => phoneOf(decoded(phone)) ?? []))].slice(0, 4),
    maybe: null,
    company: tidyLine((told.business && !told.company ? name : told.company) ?? '', 200),
    jobTitle: tidyLine(told.jobTitle ?? '', 200),
    website: linkOf(told.website ?? ''),
    city: tidyLine(told.city ?? '', 200),
  };
}
