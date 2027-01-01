// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { isOn, pathOf, textOf, titleOf, type Site } from './site.ts';

const NOBODY = new Set(
  'groups events watch marketplace messages friends gaming reel reels photo photos stories story login help settings notifications search share sharer pages policies privacy business ads home hashtag permalink media bookmarks memories saved recover r'.split(' '),
);

export const facebook: Site = {
  name: 'Facebook',
  looks: { heading: '[role="main"] h1' },
  profile(address) {
    const [who = '', more, number = ''] = pathOf(address);
    if (!isOn(address, 'facebook.com')) return null;
    const id = who === 'profile.php' ? (address.searchParams.get('id') ?? '') : who === 'people' ? number : more === undefined || more.startsWith('about') ? who : '';
    if (!/^[\w.-]{3,80}$/.test(id) || /\.php$/.test(id) || NOBODY.has(id.toLowerCase())) return null;
    return { site: 'Facebook', handle: { channel: 'facebook-page', value: id.toLowerCase() }, link: /^\d+$/.test(id) ? `https://www.facebook.com/profile.php?id=${id}` : `https://www.facebook.com/${id}` };
  },
  read(seen) {
    const heading = textOf(seen, 'heading').split('\n')[0]?.trim() ?? '';
    return heading && titleOf(seen).startsWith(heading) ? { name: heading, business: true, unsure: true } : null;
  },
};
