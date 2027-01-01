// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { first, pathOf, textOf, type Site } from './site.ts';

export const github: Site = {
  name: 'GitHub',
  looks: {
    login: 'meta[property="profile:username"]',
    person: '[itemtype$="schema.org/Person"]',
    name: '[itemtype$="schema.org/Person"] [itemprop="name"], [itemtype$="schema.org/Organization"] h1',
    company: '[itemprop="worksFor"]',
    place: '[itemprop="homeLocation"], [itemprop="location"]',
    mail: '[itemprop="email"] a[href^="mailto:"], a[itemprop="email"][href^="mailto:"]',
    website: '[itemprop="url"] a[href^="http"], a[itemprop="url"][href^="http"]',
  },
  profile(address) {
    const [login = '', more] = pathOf(address);
    if (address.hostname !== 'github.com' || more !== undefined || !/^[a-z\d-]{1,39}$/i.test(login)) return null;
    return { site: 'GitHub', handle: { channel: 'github', value: login.toLowerCase() }, link: `https://github.com/${login}` };
  },
  read(seen, { handle }) {
    if (textOf(seen, 'login').toLowerCase() !== handle.value) return null;
    return {
      name: textOf(seen, 'name'),
      business: !first(seen, 'person'),
      company: textOf(seen, 'company').replace(/^@/, ''),
      emails: [first(seen, 'mail')?.link ?? ''],
      website: first(seen, 'website')?.link ?? '',
      city: textOf(seen, 'place').split(',')[0] ?? '',
    };
  },
};
