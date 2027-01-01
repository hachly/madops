// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Seen } from '../read-page.ts';
import { nodeIn, nodesIn, saidIn, typesOf, type Node, type Told } from './site.ts';

const ABOUT = ['ProfilePage', 'AboutPage', 'ContactPage', 'WebPage'];
const SOMETHING_ELSE = /(?:Article|Posting|Product|Recipe|Event|Review|Course|Book|Movie|VideoObject|ItemList|CollectionPage|SearchResultsPage|QAPage)$/;
const BUSINESS =
  /^(?:Organization|Corporation|NGO|LocalBusiness|.*(?:Business|Store|.Service|Salon|Dealer|Agent|Agency|Clinic|Organization|Contractor|Establishment|Repair)|Attorney|Notary|Dentist|Physician|Hospital|Pharmacy|Optician|Restaurant|Bakery|CafeOrCoffeeShop|BarOrPub|Brewery|Winery|Hotel|Motel|Hostel|Resort|BedAndBreakfast|Electrician|Plumber|Locksmith|HousePainter|DaySpa|HealthClub|ExerciseGym|ChildCare|AnimalShelter|DryCleaningOrLaundry|VeterinaryCare)$/;

const isOne = (node: Node): boolean => typesOf(node).some((type) => type === 'Person' || BUSINESS.test(type));

export function readAny(seen: Seen): Told | null {
  const nodes = nodesIn(seen);
  if (nodes.some((node) => typesOf(node).some((type) => SOMETHING_ELSE.test(type)))) return null;
  const meant = nodes.filter((node) => typesOf(node).some((type) => ABOUT.includes(type))).map((node) => nodeIn(node, 'mainEntity')).filter((node) => node !== undefined);
  const known = (node: Node): Node => nodes.find((one) => one !== node && one['@id'] !== undefined && one['@id'] === node['@id']) ?? node;
  const main = meant.map((node) => ('name' in node ? node : known(node))).filter(isOne);
  const all = main.length > 0 ? main : nodes.filter(isOne);
  const [only, other] = [...new Map(all.map((node) => [(saidIn(node, 'name') || JSON.stringify(node)).toLowerCase(), node])).values()];
  if (!only || other) return null;
  const business = !typesOf(only).includes('Person');
  const contact = nodeIn(only, 'contactPoint');
  const found = {
    name: saidIn(only, 'name') || `${saidIn(only, 'givenName')} ${saidIn(only, 'familyName')}`.trim(),
    business,
    jobTitle: saidIn(only, 'jobTitle'),
    company: saidIn(only, 'worksFor'),
    emails: [saidIn(only, 'email') || saidIn(contact, 'email')],
    phones: [saidIn(only, 'telephone') || saidIn(contact, 'telephone')],
    website: saidIn(only, 'url'),
    city: saidIn(nodeIn(only, 'address') ?? nodeIn(only, 'homeLocation'), 'addressLocality'),
  };
  return found.name && (found.emails[0] || found.phones[0]) ? found : null;
}
