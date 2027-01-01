// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { goesTo, isOn, nodeIn, nodesIn, pathOf, saidIn, textOf, titleOf, typesOf, first, type Site } from './site.ts';

export const linkedin: Site = {
  name: 'LinkedIn',
  looks: {
    heading: 'main h1',
    company: 'main button[aria-label^="Current company:"]',
    headline: 'main section .text-body-medium.break-words',
    place: 'main section .text-body-small.inline.break-words',
    mail: '[role="dialog"] a[href^="mailto:"]',
    phone: 'main dd a[href^="tel:"]',
    website: 'main dd a[href^="http"][rel~="noopener"], main a[aria-label^="Visit website"]',
  },
  profile(address) {
    const [kind = '', slug = ''] = pathOf(address);
    if (!isOn(address, 'linkedin.com') || !['in', 'company', 'school', 'showcase'].includes(kind) || !slug) return null;
    return { site: 'LinkedIn', handle: { channel: 'linkedin', value: `${kind}/${slug.toLowerCase()}` }, link: `https://www.linkedin.com/${kind}/${encodeURIComponent(slug)}/` };
  },
  read(seen, { handle }) {
    const person = handle.value.startsWith('in/');
    const slug = handle.value.split('/')[1] ?? '';
    const node = nodesIn(seen).find((one) => typesOf(one).includes(person ? 'Person' : 'Organization') && [saidIn(one, 'url'), saidIn(one, '@id'), ...[one['sameAs']].flat()].some((link) => typeof link === 'string' && link.toLowerCase().includes(`/${encodeURIComponent(slug).toLowerCase()}`)));
    const title = titleOf(seen).replace(/\s*\|\s*LinkedIn\s*$/, '');
    const heading = textOf(seen, 'heading').split('\n')[0] ?? '';
    const agreed = heading ? (title.startsWith(heading) ? heading : '') : (person ? title.split(' - ')[0] : title.replace(/:\s[^:]+$/, ''));
    const name = agreed || saidIn(node, 'name');
    if (!name) return null;
    if (!person) {
      return {
        name,
        business: true,
        phones: [first(seen, 'phone')?.link ?? ''],
        website: goesTo(first(seen, 'website')?.link ?? '', 'url') || saidIn(node, 'sameAs'),
        city: saidIn(node && nodeIn(node, 'address'), 'addressLocality'),
      };
    }
    const headline = textOf(seen, 'headline') || saidIn(node, 'jobTitle');
    const [, role = '', firm = ''] = /^([^|•·\n]{2,80}?)\s+(?:at|@)\s+([^|•·\n]{2,80})/i.exec(headline) ?? [];
    return {
      name,
      business: false,
      jobTitle: role || (/[|•·\n]/.test(headline) || headline.length > 60 ? '' : headline),
      company: /^Current company:\s*(.+?)\.\s/.exec(`${first(seen, 'company')?.label ?? ''} `)?.[1] ?? (firm || saidIn(node, 'worksFor')),
      emails: (seen.marks['mail'] ?? []).map(({ link }) => link),
      city: (textOf(seen, 'place') || saidIn(node && nodeIn(node, 'address'), 'addressLocality')).split(',')[0] ?? '',
    };
  },
};
