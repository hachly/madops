// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { first, isOn, nodesIn, nodeIn, pathOf, saidIn, textOf, titleOf, written, type Site } from './site.ts';

const NOBODY = new Set('home explore search notifications messages settings compose login signup tos privacy jobs i intent share hashtag'.split(' '));
const TABS = new Set(['with_replies', 'media', 'highlights', 'articles', 'superfollows']);

export const x: Site = {
  name: 'X',
  looks: { place: '[data-testid="UserLocation"]', website: 'a[data-testid="UserUrl"], [data-testid="UserUrl"] a', about: '[data-testid="UserDescription"]' },
  profile(address) {
    const [handle = '', tab] = pathOf(address);
    if (!isOn(address, 'x.com', 'twitter.com') || !/^\w{1,15}$/.test(handle) || NOBODY.has(handle.toLowerCase()) || (tab !== undefined && !TABS.has(tab))) return null;
    return { site: 'X', handle: { channel: 'x', value: handle.toLowerCase() }, link: `https://x.com/${handle}` };
  },
  read(seen, { handle }) {
    const [, name = '', who = ''] = /^(.+) \(@(\w+)\) \/ (?:X|Twitter)$/.exec(titleOf(seen)) ?? [];
    if (who.toLowerCase() !== handle.value) return null;
    const node = nodesIn(seen).map((one) => nodeIn(one, 'mainEntity')).find((one) => saidIn(one, 'additionalName').toLowerCase() === handle.value);
    const shown = textOf(seen, 'website');
    return {
      name,
      business: false,
      unsure: true,
      ...written(textOf(seen, 'about')),
      website: shown && !/[…\s]/.test(shown) ? shown : (first(seen, 'website')?.link ?? ''),
      city: (textOf(seen, 'place') || saidIn(node, 'homeLocation')).split(',')[0] ?? '',
    };
  },
};
