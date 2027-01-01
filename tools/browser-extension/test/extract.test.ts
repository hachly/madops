// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { expect, test } from 'vitest';
import { ACCESS, subAccountIn } from '../src/api.ts';
import { peopleIn, peopleOn, personIn, phoneOf } from '../src/extract.ts';

const read = (text: string, links: string[] = []) => personIn({ text, links });

test.each([
  ['a signature', 'Best regards,\n\nMarisol Etxeberria\nHead of Growth | Lumen & Loop Studio\nT: +34 (0)943 555 018  M: +34 612 345 678\nmarisol@lumenloop.example', 'Marisol', 'Etxeberria', 'marisol@lumenloop.example', '+34 612 345 678'],
  ['Name <email>', 'Ada Byron <ada.byron@example.com>', 'Ada', 'Byron', 'ada.byron@example.com', undefined],
  ['a surname first', '"Byron, Ada" <ada@example.com>', 'Ada', 'Byron', 'ada@example.com', undefined],
  ['titles, a company and a fax', 'Dr. Jürgen von der Heide, PhD\nMüller GmbH\nFax 030/555 0123 46\nTel. 030/555 0123 45\nj.heide@mueller.example', 'Jürgen', 'von der Heide', 'j.heide@mueller.example', '030/555 0123 45'],
  ['a sentence', 'Contact Priya Raman at priya.raman@example.org or call (202) 555-0143 before 2026-12-31.', 'Priya', 'Raman', 'priya.raman@example.org', '(202) 555-0143'],
  ['a company first, VAT and IBAN', "Riverside Dental\nSam O'Neil, Practice Manager\nVAT DE123456789\nIBAN DE89 3704 0044 0532 0130 00\nsam [at] riverside [dot] example", 'Sam', "O'Neil", 'sam@riverside.example', undefined],
  ['no Latin letters', 'محمد العلي\n٠٥٠ ١٢٣ ٤٥٦٧', 'محمد', 'العلي', undefined, '050 123 4567'],
  ['00 for +', 'OLU ADEYEMI\nRealtor\n0044 20 7946 0018', 'Olu', 'Adeyemi', undefined, '+44 20 7946 0018'],
])('reads %s', (_, text, firstName, lastName, email, phone) => {
  const person = read(text);
  expect([person.firstName, person.lastName, person.emails[0], person.phones[0]]).toEqual([firstName, lastName, email, phone]);
});

test.each([
  ['Marisol Etxeberria\nHead of Growth | Lumen & Loop Studio\nwww.lumenloop.example', 'Lumen & Loop Studio', 'Head of Growth', 'https://www.lumenloop.example'],
  ['Sam Oyelaran\nSales Manager at Northwind', 'Northwind', 'Sales Manager', ''],
  ['Müller GmbH\nJürgen Heide', 'Müller GmbH', '', ''],
  ['Ada Byron\nada@example.com', '', '', ''],
])('suggests the work in %j', (text, company, jobTitle, website) => {
  expect(read(text)).toMatchObject({ company, jobTitle, website });
});

test('takes addresses from links, and only offers a name nobody wrote', () => {
  const person = read('Write to us', ['mailto:jane.doe@example.com?subject=Hi', 'tel:+12025550143', 'javascript:alert(1)']);
  expect(person).toMatchObject({ firstName: '', emails: ['jane.doe@example.com'], phones: ['+12025550143'], maybe: 'Jane Doe' });
});

test('dates, hours and markup are nobody', () => {
  expect(read('Opening hours 9:00-17:00\n12.04.2025\n<img src=x onerror=alert(1)>')).toEqual({ firstName: '', lastName: '', emails: [], phones: [], maybe: null, company: '', jobTitle: '', website: '', city: '', business: false });
  expect(phoneOf('2026-12-31')).toBeNull();
});

test('a hostile page cannot make it slow', () => {
  const started = performance.now();
  for (const piece of ['(1', 'a@a.', '1 ', 'Aa ', '-', 'a.', ' - ', 'mit ']) read(piece.repeat(4000 / piece.length));
  expect(performance.now() - started).toBeLessThan(1000);
});

test('a copied link names the Sub-account, one host is asked for', () => {
  const id = '11111111-1111-4111-8111-111111111111';
  expect(subAccountIn(`https://app.example.com/s/${id}/contacts?x=1`)).toBe(id);
  expect(subAccountIn(` app.example.com/s/${id} `)).toBe(id);
  expect(() => subAccountIn('https://app.example.com/contacts')).toThrow('/s/');
  expect(ACCESS).toEqual({ origins: ['https://api.chtly.com/*'] });
});

const names = (people: { firstName: string; lastName: string; emails: string[]; phones: string[] }[]) => people.map((p) => [`${p.firstName} ${p.lastName}`.trim(), p.emails[0] ?? p.phones[0]].join(' '));

test.each([
  ['a list of addresses', 'Ada Byron <ada@example.com>, Bo Li <bo@example.com>; Cy Oduya <cy@example.org>', ['Ada Byron ada@example.com', 'Bo Li bo@example.com', 'Cy Oduya cy@example.org']],
  ['a table', 'Ada Byron\tada@example.com\t+12025550143\nBo Li\tbo@example.com\t+12025550144', ['Ada Byron ada@example.com', 'Bo Li bo@example.com']],
  ['blocks', 'Ada Byron\nCEO\nada@example.com\n\nBo Li\nSales Manager\n+1 202 555 0144', ['Ada Byron ada@example.com', 'Bo Li +1 202 555 0144']],
  ['vCards', 'BEGIN:VCARD\nN:Byron;Ada;;;\nEMAIL;TYPE=work:ada@example.com\nEND:VCARD\nBEGIN:VCARD\nFN:Bo Li\nTEL:+12025550144\nEND:VCARD', ['Ada Byron ada@example.com', 'Bo Li +12025550144']],
  ['one person with two emails', 'Ada Byron\nada@example.com\nada.byron@example.org', []],
])('finds the people in %s', (_, text, expected) => {
  expect(names(peopleIn({ text, links: [] }))).toEqual(expected);
});

test('people on a page: marked twice is once, and at most 25', () => {
  const card = { name: '', text: 'Ada Byron\nWrite to me', links: ['mailto:ada@example.com'] };
  expect(names(peopleOn([{ name: 'Ada M. Byron', text: '', links: ['mailto:ADA@example.com', 'tel:+12025550143'] }, card]))).toEqual(['Ada M. Byron ada@example.com']);
  expect(peopleOn(Array.from({ length: 60 }, (_, n) => ({ name: `P${n}`, text: '', links: [`mailto:p${n}@example.com`] })))).toHaveLength(25);
});
