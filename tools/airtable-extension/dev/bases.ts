// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { ExampleBase } from './airtable.ts';

const FIRST = ['Ava', 'Noah', 'Mia', 'Leo', 'Zoe', 'Eli', 'Ivy', 'Max', 'Lena', 'Omar', 'Priya', 'Tariq', 'Nina', 'Hugo', 'Sofia', 'Kenji', 'Amara', 'Theo', 'Freya', 'Mateo'];
const LAST = ['Example', 'Sample', 'Tester', 'Placeholder', 'Demo', 'Mock', 'Fixture', 'Specimen', 'Dummy', 'Trial', 'Model', 'Pattern', 'Draft', 'Proto', 'Stub', 'Token', 'Proxy', 'Blank', 'Generic', 'Nominal'];
const pick = (list: string[], at: number): string => list[at % list.length] ?? '';
const option = (name: string): { id: string; name: string } => ({ id: `sel${name}`, name });

export function exampleBases(run = 'dev', size = 500): { [name: string]: ExampleBase } {
  return {
    leads: {
      id: 'appLeads',
      name: 'Lead tracker',
      installationId: 'bliLeads',
      tables: [
        {
          id: 'tblLeads',
          name: 'Leads',
          fields: [
            { id: 'fldName', name: 'Lead', type: 'singleLineText' },
            { id: 'fldMail', name: 'Email address', type: 'email' },
            { id: 'fldPhone', name: 'Mobile', type: 'phoneNumber' },
            { id: 'fldOrg', name: 'Business', type: 'singleLineText' },
            { id: 'fldTags', name: 'Interested in', type: 'multipleSelects' },
            { id: 'fldId', name: 'madOps ID', type: 'singleLineText' },
          ],
          views: [
            { id: 'viwAll', name: 'All leads' },
            { id: 'viwWeb', name: 'Wants a website', only: (cells) => JSON.stringify(cells['fldTags']).includes('Website') },
          ],
          records: Array.from({ length: size }, (_, i) => ({
            id: `recLead${i}`,
            cells: {
              fldName: `${pick(FIRST, i)} ${pick(LAST, Math.floor(i / FIRST.length) + i)}`,
              fldMail: `lead${i}.${run}@example.com`,
              fldPhone: `+44 7700 900${String(i % 1000).padStart(3, '0')}`,
              fldOrg: `${pick(LAST, i)} Studio`,
              fldTags: i % 3 === 0 ? [option('Website'), option('Ads')] : [option('Ads')],
            },
          })),
        },
      ],
    },
    guests: {
      id: 'appGuests',
      name: 'Open house',
      installationId: 'bliGuests',
      activeTable: 'tblGuests',
      selected: ['recGuest0', 'recGuest1'],
      tables: [
        { id: 'tblRooms', name: 'Rooms', fields: [{ id: 'fldRoom', name: 'Room', type: 'singleLineText' }], views: [{ id: 'viwRooms', name: 'Grid view' }], records: [] },
        {
          id: 'tblGuests',
          name: 'Gäste',
          fields: [
            { id: 'fldNr', name: 'Nr.', type: 'autoNumber' },
            { id: 'fldNach', name: 'Nachname', type: 'singleLineText' },
            { id: 'fldVor', name: 'Vorname', type: 'singleLineText' },
            { id: 'fldKontakt', name: 'Kontakt', type: 'formula' },
            { id: 'fldLabels', name: 'Notizen', type: 'multilineText' },
          ],
          views: [{ id: 'viwGuests', name: 'Alle' }],
          records: ['Ada', 'Ben', 'Cleo', 'Dana'].map((name, i) => ({
            id: `recGuest${i}`,
            cells: { fldNr: i + 1, fldNach: pick(LAST, i), fldVor: name, fldKontakt: i === 3 ? '' : `gast${i}.${run}@example.com`, fldLabels: 'vip, open house' },
          })),
        },
      ],
    },
  };
}
