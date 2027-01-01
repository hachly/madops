// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { first, goesTo, pathOf, textOf, titleOf, type Site } from './site.ts';

export const googleMaps: Site = {
  name: 'Google Maps',
  looks: { heading: '[role="main"] h1', phone: '[data-item-id^="phone:tel:"]', website: 'a[data-item-id="authority"]', address: '[data-item-id="address"]', code: '[data-item-id="oloc"]' },
  profile(address) {
    const [maps, place] = pathOf(address);
    if (!/^(?:(?:www|maps)\.)?google(?:\.[a-z]{2,3}){1,2}$/.test(address.hostname) || maps !== 'maps' || place !== 'place') return null;
    const [, id] = [...address.href.matchAll(/!1s(0x[\da-f]{1,16}:0x[\da-f]{1,16})/gi)].at(-1) ?? [];
    if (!id) return null;
    return { site: 'Google Maps', handle: { channel: 'google-maps', value: id.toLowerCase() }, link: `https://www.google.com/maps?cid=${BigInt(id.split(':')[1] ?? 0)}` };
  },
  read(seen) {
    const heading = (seen.marks['heading'] ?? []).map(({ text }) => text).find((text) => text && titleOf(seen).startsWith(text));
    const [phone, website] = [first(seen, 'phone'), first(seen, 'website')];
    if (!heading || !(phone ?? website ?? first(seen, 'address'))) return null;
    return {
      name: heading,
      business: true,
      phones: [phone?.id.replace('phone:tel:', '') ?? ''],
      website: website ? goesTo(website.link, 'q') : '',
      city: /^[\dA-Z]{4,8}\+[\dA-Z]{2,3}\s+([^,]+)/.exec(textOf(seen, 'code'))?.[1] ?? '',
    };
  },
};
