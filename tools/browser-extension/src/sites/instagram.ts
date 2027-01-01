// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { first, goesTo, isOn, pathOf, textOf, titleOf, written, type Site } from './site.ts';

const NOBODY = new Set('p reel reels explore stories direct accounts about legal web challenge'.split(' '));

export const instagram: Site = {
  name: 'Instagram',
  looks: { about: 'main header', website: 'main header a[href*="//l.instagram.com/"]' },
  profile(address) {
    const [handle = '', more] = pathOf(address);
    if (!isOn(address, 'instagram.com') || !/^[\w.]{1,30}$/.test(handle) || NOBODY.has(handle.toLowerCase()) || (more !== undefined && !['reels', 'tagged'].includes(more))) return null;
    return { site: 'Instagram', handle: { channel: 'instagram-profile', value: handle.toLowerCase() }, link: `https://www.instagram.com/${handle}/` };
  },
  read(seen, { handle }) {
    const [, name = '', who = ''] = /^(?:(.+) )?\(?@([\w.]+)\)? • Instagram/.exec(titleOf(seen)) ?? [];
    if (who.toLowerCase() !== handle.value) return null;
    return { name, business: false, unsure: true, ...written(textOf(seen, 'about')), website: goesTo(first(seen, 'website')?.link ?? '', 'u') };
  },
};
