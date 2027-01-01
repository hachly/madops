// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { expect, test } from 'vitest';
import type { Mark, Seen } from '../src/read-page.ts';
import { looksFor, onPage } from '../src/sites/index.ts';

const mark = (given: Partial<Mark>): Mark[] => [{ text: '', label: '', link: '', id: '', ...given }];
const seen = (address: string, title: string, marks: Record<string, Mark[]> = {}, ...told: unknown[]): Seen => ({ address, title, marks, told: told.map((one) => JSON.stringify(one)) });
const PLACE = 'https://www.google.com/maps/place/Quayside+Bakery/@38.7,-9.1,17z/data=!3m1!4b1!4m6!3m5!1s0xd1933a0b1c2d3e4:0x1f!8m2!3d38.7!4d-9.1';

test('a LinkedIn person', () => {
  const page = seen('https://www.linkedin.com/in/Zinnia-Quarrington-42/?trk=x', '(3) Zinnia Quarrington | LinkedIn', {
    heading: mark({ text: 'Zinnia Quarrington' }),
    headline: mark({ text: 'Head of Growth at Tidewater Oats' }),
    company: mark({ label: 'Current company: Tidewater Oats Ltd. Click to skip to experience card' }),
    place: mark({ text: 'Lisbon, Portugal' }),
  });
  expect(onPage(page)).toMatchObject({
    person: { firstName: 'Zinnia', lastName: 'Quarrington', jobTitle: 'Head of Growth', company: 'Tidewater Oats Ltd', city: 'Lisbon', emails: [], business: false },
    profile: { handle: { channel: 'linkedin', value: 'in/zinnia-quarrington-42' }, link: 'https://www.linkedin.com/in/Zinnia-Quarrington-42/' },
  });
});

test("nothing is taken from the page LinkedIn showed before, or from a headline that isn't a job", () => {
  const before = { '@graph': [{ '@type': 'Person', name: 'Somebody Before', url: 'https://www.linkedin.com/in/somebody-before', jobTitle: ['Baker'] }] };
  const marks = { heading: mark({ text: 'Zinnia Quarrington' }), headline: mark({ text: 'Growth | Oats | Dogs 🐕' }) };
  expect(onPage(seen('https://www.linkedin.com/in/zinnia/', 'Zinnia Quarrington | LinkedIn', marks, before))?.person).toMatchObject({ firstName: 'Zinnia', jobTitle: '', company: '' });
  expect(onPage(seen('https://www.linkedin.com/in/zinnia/', 'Somebody Before | LinkedIn', marks, before))).toBeNull();
});

test('a LinkedIn company', () => {
  const page = seen('https://www.linkedin.com/company/tidewater-oats/about/', 'Tidewater Oats: About | LinkedIn', { website: mark({ link: 'https://www.linkedin.com/redir/redirect?url=https%3A%2F%2Ftidewater%2Eexample%2F&x=1' }), phone: mark({ link: 'tel:+351210000000' }) });
  expect(onPage(page)?.person).toMatchObject({ firstName: 'Tidewater Oats', lastName: '', company: 'Tidewater Oats', business: true, website: 'https://tidewater.example/', phones: ['+351210000000'] });
});

test('an X profile, and only that', () => {
  const marks = { about: mark({ text: 'Oats. zinnia@tidewater.example or +351 912 000 000. 12 345 678 bowls' }), place: mark({ text: 'Lisbon' }), website: mark({ text: 'tidewater.example', link: 'https://t.co/abc' }) };
  expect(onPage(seen('https://x.com/ZinniaQ', '(2) Zinnia Quarrington 🌾 (@ZinniaQ) / X', marks))).toMatchObject({
    person: { firstName: 'Zinnia', lastName: 'Quarrington', emails: ['zinnia@tidewater.example'], phones: ['+351 912 000 000'], website: 'https://tidewater.example/', city: 'Lisbon' },
    profile: { handle: { channel: 'x', value: 'zinniaq' } },
    unsure: true,
  });
  expect(onPage(seen('https://x.com/ZinniaQ', 'Somebody Before (@before) / X', marks))).toBeNull();
  for (const path of ['home', 'ZinniaQ/status/1', 'search?q=oats', 'ZinniaQ/followers']) expect(onPage(seen(`https://x.com/${path}`, 'Zinnia (@ZinniaQ) / X'))).toBeNull();
});

test('a Google Maps place, but not a street or a list of results', () => {
  const marks = { heading: mark({ text: 'Quayside Bakery' }), phone: mark({ id: 'phone:tel:+351210000001' }), website: mark({ link: 'https://quayside.example/' }), code: mark({ text: 'PV52+8G Lisbon, Portugal' }) };
  expect(onPage(seen(PLACE, 'Quayside Bakery - Google Maps', marks))).toMatchObject({
    person: { firstName: 'Quayside Bakery', company: 'Quayside Bakery', phones: ['+351210000001'], website: 'https://quayside.example/', city: 'Lisbon' },
    profile: { handle: { channel: 'google-maps', value: '0xd1933a0b1c2d3e4:0x1f' }, link: 'https://www.google.com/maps?cid=31' },
  });
  expect(onPage(seen(PLACE, 'Quayside Bakery - Google Maps', { heading: marks.heading }))).toBeNull();
  expect(onPage(seen('https://www.google.com/maps/search/bakery/', 'bakery - Google Maps', marks))).toBeNull();
});

test('Instagram, Facebook, GitHub and Yelp', () => {
  expect(onPage(seen('https://www.instagram.com/quayside.bakes/', 'Quayside Bakes (@quayside.bakes) • Instagram photos and videos'))?.profile?.handle).toEqual({ channel: 'instagram-profile', value: 'quayside.bakes' });
  expect(onPage(seen('https://www.facebook.com/quaysidebakery', '(1) Quayside Bakery | Facebook', { heading: mark({ text: 'Quayside Bakery' }) }))?.person).toMatchObject({ firstName: 'Quayside Bakery', business: true });
  expect(onPage(seen('https://www.facebook.com/groups/', 'Groups | Facebook', { heading: mark({ text: 'Groups' }) }))).toBeNull();
  const github = { login: mark({ text: 'zinniaq' }), person: mark({}), name: mark({ text: 'Zinnia Quarrington' }), company: mark({ text: '@tidewater' }) };
  expect(onPage(seen('https://github.com/zinniaq', 'zinniaq (Zinnia Quarrington) · GitHub', github))?.person).toMatchObject({ firstName: 'Zinnia', company: 'tidewater', business: false });
  expect(onPage(seen('https://github.com/features', 'GitHub Features'))).toBeNull();
  const yelp = { '@type': 'Bakery', name: 'Quayside Bakery', telephone: '+12025550143', address: { addressLocality: 'Lisbon' } };
  expect(onPage(seen('https://www.yelp.com/biz/quayside-bakery-lisbon', 'QUAYSIDE BAKERY - Updated - Yelp', { heading: mark({ text: 'Quayside Bakery' }) }, yelp))?.person).toMatchObject({ phones: ['+12025550143'], city: 'Lisbon' });
});

test("any other site's own details, when they are about exactly one", () => {
  const dentist = { '@type': 'Dentist', name: 'Harbour Teeth', telephone: '+44 20 7946 0018', url: 'https://harbourteeth.example' };
  const at = (...told: unknown[]) => onPage(seen('https://harbourteeth.example/contact', 'Contact', {}, ...told));
  expect(at({ '@graph': [dentist, { '@type': 'WebSite', name: 'Harbour Teeth' }] })).toMatchObject({ person: { firstName: 'Harbour Teeth', business: true, phones: ['+44 20 7946 0018'] }, profile: null });
  expect(at({ '@type': 'ProfilePage', mainEntity: { '@type': 'Person', name: 'Ada Byron', email: 'mailto:ada@harbourteeth.example' } }, dentist)?.person).toMatchObject({ firstName: 'Ada', emails: ['ada@harbourteeth.example'] });
  expect(at(dentist, { ...dentist, name: 'Another' })).toBeNull();
  expect(at({ '@type': 'NewsArticle', author: { '@type': 'Person', name: 'Ada Byron' } }, dentist)).toBeNull();
  expect(at({ '@type': 'Organization', name: 'Only a name' })).toBeNull();
  expect(looksFor('https://harbourteeth.example/contact')).toEqual({});
});

test('a page can only give short plain words, real addresses and web links', () => {
  const hostile = { '@type': 'Person', name: `<img src=x onerror=alert(1)>\n${'a'.repeat(5000)}`, email: 'a@b.example', url: 'javascript:alert(1)', jobTitle: { toString: 1 }, telephone: 'call me' };
  const person = onPage(seen('https://hostile.example/', '', {}, hostile))?.person;
  expect(person?.lastName.length).toBeLessThanOrEqual(200);
  expect(person).toMatchObject({ website: '', jobTitle: '', phones: [], emails: ['a@b.example'] });
  expect(onPage({ address: 'https://x.example/', title: '', marks: {}, told: ['{"@type":', 'null', '[[1]]'] })).toBeNull();
});
