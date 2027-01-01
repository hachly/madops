// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Selected, SomeoneSeen } from './read-selection.ts';

export interface Person {
  firstName: string;
  lastName: string;
  emails: string[];
  phones: string[];
  maybe: string | null;
  company: string;
  jobTitle: string;
  website: string;
  city: string;
  business: boolean;
}

const MOST = 4;
const EMAIL = /[\p{L}\p{N}._%+'-]{1,64}@(?:[\p{L}\p{N}](?:[\p{L}\p{N}-]{0,61}[\p{L}\p{N}])?\.)+\p{L}{2,24}/gu;
const PHONE = /(?<![\p{L}\p{N}@#])(?:\+|\()?\d[\d().\s\u2010-\u2015/-]{5,28}\d(?!\p{L})/gu;
const NOT_A_PHONE = /^(?:\d{4}[-/.]\d{1,2}[-/.]\d{1,2}|\d{1,2}[-/.]\d{1,2}[-/.]\d{2,4})(?!\d)/;
const OTHER_NUMBER = /(?:\b(?:fax|telefax|vat|tax|iban|ein|reg(?:istration)?|company|order|invoice|ref(?:erence)?|account|id|license|licence|zip|ust|hrb|siret|abn)\b[\s.:#-]*(?:no|nr|number|id|idnr)?|\bf)[\s.:#-]*$/iu;
const MOBILE = /\b(?:m|mob|mobile|cell|handy|mobil|m[oó]vil|portable|whatsapp)\b[\s.:-]*$/iu;

const SIGN_OFF =
  /^(?:(?:many |with |warm |kind |best |mit )*(?:thanks|thank you|regards|wishes|cheers|sincerely|yours\b.*|best|freundlichen gr[uü](?:ß|ss)en|gr[uü](?:ß|ss)e|cordialement|bien [aà] vous|saludos|un saludo|atentamente|groet(?:en)?|met vriendelijke groet)|sent from my .*|hi|hello|dear|hey)[\s,.!-]*$/iu;
const LABEL = /^(?:full name|name|from|to|cc|contact|contact person|attn|owner|agent|written by|posted by|author|by)\s*[:\-–]\s*/iu;
const TITLE = /^(?:mr|mrs|ms|miss|mx|dr|prof|professor|sir|dame|rev|herr|frau|mme|mlle|sr|sra)\.?\s+/iu;
const AFTER = /\s*(?:[|•·–—/]|\s-\s|,|\().*$/u;
const LETTERS_AFTER = /[\s,]+(?:ph\.?d|md|mba|msc|bsc|ma|ba|cpa|esq|dds|rn|jr|sr|i{2,3})\.?$/iu;
const COMPANY = 'ltd limited inc llc llp gmbh ag kg bv nv sa sas srl plc co corp corporation company group holdings partners agency studio studios labs solutions services consulting'.split(' ');
const ROLE =
  'manager director ceo cto cfo coo cmo vp head lead president founder cofounder co-founder owner partner sales marketing engineer developer designer consultant advisor assistant officer executive realtor broker attorney lawyer doctor teacher'.split(' ');
const NOT_A_NAME = new Set([
  ...COMPANY,
  ...ROLE,
  ...(
    'email e-mail mail phone tel telephone mobile cell fax call office address website web contact about team support info help home menu read more view profile message connect follow the and or of for at our your with to in on ' +
    'street road avenue lane suite floor building university college school hospital clinic dental bank hotel restaurant department street'
  ).split(' '),
]);
const PARTICLES = new Set('de del della di da das do dos du la le van von der den ter ten zu zur bin ibn al el y e af av'.split(' '));

function plain(text: string): string {
  return text
    .normalize('NFC')
    .replace(/[\u00ad\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g, '')
    .replace(/[\u0660-\u0669\u06f0-\u06f9]/g, (digit) => String((digit.codePointAt(0) ?? 0) & 15))
    .replace(/\s*[[({]\s*at\s*[\])}]\s*/gi, '@')
    .replace(/\s*[[({]\s*dot\s*[\])}]\s*/gi, '.')
    .replace(/[^\S\n]+/g, ' ');
}

export function tidyLine(text: string, most: number): string {
  return plain(text).replace(/\p{Extended_Pictographic}|\p{Regional_Indicator}|\p{Emoji_Modifier}|\ufe0f|\p{Cc}/gu, ' ').replace(/\s+/g, ' ').trim().slice(0, most);
}

export const emailsIn = (text: string): string[] => unique([...plain(text).matchAll(EMAIL)].map((found) => found[0].replace(/^['.]+/, '')));

const unique = (values: string[]): string[] => [...new Map(values.map((v) => [v.toLowerCase(), v])).values()].slice(0, MOST);

function decoded(href: string): string {
  const value = href.replace(/^\w+:/, '').split('?')[0] ?? '';
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

export function phoneOf(raw: string): string | null {
  const tidy = plain(raw)
    .trim()
    .replace(/^00(?=[1-9])/, '+')
    .replace(/^(\+[\d\s]+)\(0\)/, '$1')
    .replace(/[\u2010-\u2015]/g, '-')
    .replace(/\s+/g, ' ');
  const digits = tidy.replace(/\D/g, '').length;
  return digits >= 7 && digits <= 15 && !NOT_A_PHONE.test(tidy) ? tidy : null;
}

function phonesIn(text: string): string[] {
  const mobiles: string[] = [];
  const others: string[] = [];
  for (const line of text.split(/\n|\s\/\s/)) {
    for (const found of line.matchAll(PHONE)) {
      const before = line.slice(0, found.index);
      const phone = OTHER_NUMBER.test(before) ? null : phoneOf(found[0]);
      if (phone) (MOBILE.test(before) ? mobiles : others).push(phone);
    }
  }
  return [...mobiles, ...others];
}

function sameNumbers(phones: string[]): string[] {
  const kept = new Map<string, string>();
  for (const phone of phones) {
    const digits = phone.replace(/\D/g, '');
    const same = [...kept.keys()].find((held) => held.endsWith(digits.replace(/^0/, '')) || digits.endsWith(held.replace(/^0/, '')));
    if (same === undefined) kept.set(digits, phone);
    else if (phone.startsWith('+') && !kept.get(same)?.startsWith('+')) kept.set(same, phone);
  }
  return [...kept.values()].slice(0, MOST);
}

function nameIn(line: string): string | null {
  let text = line.trim().replace(LABEL, '').replace(/^["'“‘<\s-]+|["'”’>\s]+$/gu, '');
  const turned = /^([\p{L}'’ -]+),\s*([\p{L}'’. -]+)$/u.exec(text);
  if (turned && !(turned[2] ?? '').split(' ').some((w) => NOT_A_NAME.has(w.toLowerCase())) && !LETTERS_AFTER.test(text)) text = `${turned[2]} ${turned[1]}`;
  text = text.replace(TITLE, '').replace(LETTERS_AFTER, '').replace(AFTER, '').replace(LETTERS_AFTER, '').replace(/[,;:]+$/, '').trim();
  if (!text || text.length > 60 || SIGN_OFF.test(text)) return null;
  const words = text.split(/\s+/);
  if (words.length > 5) return null;
  let named = false;
  for (const [at, word] of words.entries()) {
    if (!/^\p{L}[\p{L}\p{M}'’.-]*$/u.test(word) || NOT_A_NAME.has(word.toLowerCase().replace(/\.$/, ''))) return null;
    const small = /^\p{Ll}/u.test(word);
    if (small && !(at > 0 && PARTICLES.has(word.toLowerCase()))) return null;
    if (!small) named = true;
  }
  if (!named) return null;
  if (words.length > 1 && text === text.toUpperCase() && text !== text.toLowerCase()) {
    return text.toLowerCase().replace(/(^|[\s'’-])\p{L}/gu, (start) => start.toUpperCase());
  }
  return text;
}

const folded = (text: string): string => text.normalize('NFD').replace(/\P{L}/gu, '').toLowerCase();

function inEmail(name: string, emails: string[]): boolean {
  const words = name.split(/\s+/).map(folded).filter((w) => w.length > 1);
  return emails.some((email) => {
    const local = email.split('@')[0] ?? '';
    const parts = local.split(/[._+-]/).map(folded);
    return words.some((word) => parts.includes(word) || (word.length > 2 && folded(local).includes(word)));
  });
}

function fromEmail(email: string | undefined): string | null {
  const parts = (email?.split('@')[0] ?? '').split('+')[0]?.split(/[._-]/).filter((p) => /^\p{L}{2,}$/u.test(p)) ?? [];
  if (parts.length < 2 || parts.length > 3 || parts.some((p) => NOT_A_NAME.has(p.toLowerCase()))) return null;
  return parts.map((p) => p.charAt(0).toUpperCase() + p.slice(1).toLowerCase()).join(' ');
}

export function splitName(name: string): { firstName: string; lastName: string } {
  const [first = '', ...rest] = name.trim().split(/\s+/);
  return { firstName: first.slice(0, 200), lastName: rest.join(' ').slice(0, 200) };
}

function withoutLeadIn(run: string): string {
  const words = run.split(' ');
  while (NOT_A_NAME.has((words[0] ?? '').toLowerCase())) words.shift();
  return words.join(' ');
}

export function webAddress(typed: string): string {
  const address = typed.trim();
  return address === '' || /^[a-z][a-z\d+.-]*:/i.test(address) ? address : `https://${address}`;
}

function workIn(lines: string[]): { company: string; jobTitle: string } {
  const has = (part: string, words: string[]): boolean => part.toLowerCase().split(/[\s,.()&/]+/).some((word) => words.includes(word));
  let [company, jobTitle] = ['', ''];
  for (const line of lines) {
    if (line.length > 120 || /[!?]/.test(line)) continue;
    const parts = line.split(/\s*[|•·,]\s*|\s+[-–—@]\s+|\s+at\s+/).map((part) => part.trim()).filter(Boolean);
    const firm = parts.find((part) => has(part.split(' ').at(-1) ?? '', COMPANY) && part.length <= 60);
    const role = parts.find((part) => part !== firm && has(part, ROLE) && part.split(' ').length <= 6);
    const other = parts.filter((part) => part !== role && nameIn(part) === null);
    jobTitle ||= role ?? '';
    company ||= firm ?? (role && parts.length === 2 ? (other[0] ?? (parts[0] === role ? (parts[1] ?? '') : '')) : '');
  }
  return { company, jobTitle };
}

export function personIn(selected: Selected): Person {
  const text = plain(selected.text);
  const linked = (scheme: string): string[] => selected.links.filter((href) => href.toLowerCase().startsWith(`${scheme}:`)).map((href) => plain(decoded(href)));
  const emails = unique([...text.matchAll(EMAIL), ...linked('mailto').flatMap((address) => [...address.matchAll(EMAIL)])].map((found) => found[0].replace(/^['.]+/, '')));
  const withoutAddresses = text.replace(EMAIL, '\u0000').replace(/\b(?:https?:\/\/|www\.)\S+/gi, '\u0000');
  const website = /\b(?:https?:\/\/|www\.)[^\s<>"']+/i.exec(text)?.[0].replace(/[).,;:]+$/, '').slice(0, 290) ?? '';
  const phones = sameNumbers([...phonesIn(withoutAddresses), ...linked('tel').flatMap((number) => phoneOf(number) ?? [])]);

  const lines = withoutAddresses.replace(PHONE, '\u0000').split('\n');
  const beside = lines.filter((line) => line.includes('\u0000')).map((line) => nameIn(line.split('\u0000')[0]?.replace(/[\s<([:,-]+$/, '') ?? ''));
  const alone = lines.filter((line) => !line.includes('\u0000')).map(nameIn);
  const inOrder = [...beside, ...alone].filter((name) => name !== null);
  const full = (name: string): boolean => name.includes(' ') || !/^[\p{Script=Latin}\p{Script=Cyrillic}\p{Script=Greek}]/u.test(name);
  const runs = [...withoutAddresses.matchAll(/\p{Lu}[\p{L}'’-]+(?: \p{Lu}[\p{L}'’-]+){1,3}/gu)].map((run) => nameIn(withoutLeadIn(run[0]))).filter((name) => name !== null);

  const sure = inOrder.find((name) => full(name) && inEmail(name, emails)) ?? runs.find((name) => inEmail(name, emails)) ?? inOrder.find(full);
  const lone = inOrder.find((name) => inEmail(name, emails)) ?? (lines.filter((line) => line.trim()).length === 1 ? inOrder[0] : undefined);
  const name = sure ?? lone;
  return { ...splitName(name ?? ''), emails, phones, maybe: name ? null : (inOrder[0] ?? runs[0] ?? fromEmail(emails[0])), ...workIn(lines.filter((line) => !line.includes('\u0000'))), website: webAddress(website), city: '', business: false };
}

export const MOST_PEOPLE = 25;

function each(people: Person[]): Person[] {
  const kept: Person[] = [];
  const nameOf = (person: Person): string => folded(person.firstName + person.lastName);
  const digits = (person: Person): string[] => person.phones.map((phone) => phone.replace(/\D/g, '').slice(-9));
  for (const person of people) {
    if (person.emails.length + person.phones.length === 0) continue;
    const same = kept.find((other) => {
      if (person.emails.some((email) => other.emails.some((held) => held.toLowerCase() === email.toLowerCase()))) return true;
      if (nameOf(person) && nameOf(other)) return nameOf(person) === nameOf(other) && !(person.emails.length && other.emails.length);
      return digits(person).some((phone) => digits(other).includes(phone));
    });
    if (!same) {
      kept.push(person);
      continue;
    }
    if (!nameOf(same)) Object.assign(same, { firstName: person.firstName, lastName: person.lastName });
    same.emails = unique([...same.emails, ...person.emails]);
    same.phones = sameNumbers([...same.phones, ...person.phones]);
    same.company ||= person.company;
    same.jobTitle ||= person.jobTitle;
    same.website ||= person.website;
  }
  return kept.slice(0, MOST_PEOPLE);
}

function vcardsIn(text: string): Person[] {
  return [...text.matchAll(/BEGIN:VCARD([\s\S]{0,20000}?)END:VCARD/gi)].map(([, card = '']) => {
    const lines = card.replace(/\r?\n[ \t]/g, '').split(/\r?\n/);
    const values = (name: string): string[] =>
      lines.flatMap((line) => {
        const [, value] = new RegExp(`^(?:[\\w-]+\\.)?${name}(?:;[^:]*)?:(.*)$`, 'i').exec(line) ?? [];
        return value ? [value.replace(/\\n/gi, ' ').replace(/\\(.)/g, '$1').trim()] : [];
      });
    const [last = '', first = ''] = (values('N')[0] ?? '').split(';');
    const name = first || last ? { firstName: first.slice(0, 200), lastName: last.slice(0, 200) } : splitName(values('FN')[0] ?? '');
    return {
      ...name,
      emails: unique(values('EMAIL').flatMap((email) => email.match(EMAIL) ?? [])),
      phones: sameNumbers(values('TEL').flatMap((phone) => phoneOf(phone.replace(/^tel:/i, '')) ?? [])),
      maybe: null,
      company: (values('ORG')[0] ?? '').split(';')[0]?.slice(0, 200) ?? '',
      jobTitle: (values('TITLE')[0] ?? '').slice(0, 200),
      website: webAddress(values('URL')[0] ?? ''),
      city: '',
      business: false,
    };
  });
}

export function peopleIn({ text }: Selected): Person[] {
  const tidy = text.replace(/\r/g, '');
  const ways = [vcardsIn(tidy), ...[/\n[^\S\n]*\n/, /\n/, /[;\n]|,(?=[^,]*@)/].map((between) => tidy.split(between).slice(0, 400).map((part) => personIn({ text: part, links: [] })).filter((person) => person.firstName))].map(each);
  const best = ways.reduce((most, way) => (way.length > most.length ? way : most));
  return best.length > 1 ? best : [];
}

export function peopleOn(seen: SomeoneSeen[]): Person[] {
  return each(
    seen.flatMap(({ name, text, links }) => {
      const cards = vcardsIn(text);
      if (cards.length > 0) return cards;
      const person = personIn({ text, links });
      return [name ? { ...person, ...splitName(plain(name)), maybe: null } : person];
    }),
  );
}
