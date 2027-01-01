// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { first, goesTo, nodeIn, nodesIn, pathOf, saidIn, textOf, titleOf, type Site } from './site.ts';

export const yelp: Site = {
  name: 'Yelp',
  looks: { heading: 'main h1, h1', website: 'a[href*="/biz_redir?"][href*="website_link_type=website"]' },
  profile(address) {
    const [biz, slug = ''] = pathOf(address);
    if (!/^(?:www\.|m\.)?yelp(?:\.[a-z]{2,3}){1,2}$/.test(address.hostname) || biz !== 'biz' || !slug) return null;
    return { site: 'Yelp', handle: { channel: 'yelp', value: slug.toLowerCase() }, link: `https://www.yelp.com/biz/${encodeURIComponent(slug)}` };
  },
  read(seen) {
    const heading = textOf(seen, 'heading');
    if (!heading || !titleOf(seen).toLowerCase().includes(heading.toLowerCase())) return null;
    const node = nodesIn(seen).find((one) => saidIn(one, 'name') === heading && 'address' in one);
    return {
      name: heading,
      business: true,
      phones: [saidIn(node, 'telephone')],
      website: goesTo(first(seen, 'website')?.link ?? '', 'url'),
      city: saidIn(node && nodeIn(node, 'address'), 'addressLocality'),
    };
  },
};
