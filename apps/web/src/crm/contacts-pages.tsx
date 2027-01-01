// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useParams } from '@tanstack/react-router';
import { useOptionalApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { contactKind } from '../records/kinds.ts';
import { RecordList } from '../records/list/record-list.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { RecordAvatar } from '../shared/contact-avatar.tsx';
import { ListActions, ListBulkActions } from './list-actions.tsx';

const CONTACT_COLUMNS = ['firstName', 'lastName', 'email', 'phone', 'type', 'city', 'companyName', 'dateOfBirth', 'source', 'timeZone'] as const;
const EXPORTABLE = new Set<string>([...CONTACT_COLUMNS, 'tags', 'ownerId', 'createdAt', 'engagementScore']);

const IMPORT_ONLY = [
  { key: 'otherPhone', label: 'crm.import.otherPhone', standsInFor: 'phone' },
  { key: 'phoneLabel', label: 'crm.import.phoneLabel' },
  { key: 'otherPhoneLabel', label: 'crm.import.otherPhoneLabel' },
  { key: 'address.street', label: 'crm.import.street' },
  { key: 'address.postalCode', label: 'crm.import.postalCode' },
  { key: 'address.region', label: 'crm.import.region' },
  { key: 'address.country', label: 'crm.import.country' },
  { key: 'tags', label: 'crm.import.rowTags' },
] as const;

const IMPORT_DND = [
  { key: 'dnd', channel: 'crm.dnd.all' },
  { key: 'dnd.email', channel: 'crm.dnd.channel.email' },
  { key: 'dnd.sms', channel: 'crm.dnd.channel.sms' },
  { key: 'dnd.calls', channel: 'crm.dnd.channel.calls' },
] as const;

export const HEADER_ALIASES: Readonly<Record<string, readonly string[]>> = {
  fullName: ['Full Name', 'Name', 'Contact Name', 'Customer Name', 'Client Name', 'Patient Name', 'Contact', 'Customer', 'Client', 'Patient'],
  firstName: ['First Name', 'First', 'Given Name', 'Forename', 'Vorname'],
  lastName: ['Last Name', 'Last', 'Surname', 'Family Name', 'Nachname'],
  email: ['Email', 'Email Address', 'E-mail', 'E-mail Address', 'Primary Email', 'Work Email'],
  phone: ['Phone', 'Phone Number', 'Telephone', 'Telephone Number', 'Tel', 'Work Phone', 'Business Phone', 'Primary Phone', 'Telefon', 'Phone 1'],
  otherPhone: ['Mobile Phone Number', 'Mobile Phone', 'Mobile', 'Mobile Number', 'Cell', 'Cell Phone', 'Other Phone', 'Additional Phone', 'Phone 2', 'Handy', 'Phone 3', 'Phone 4', 'Phone 5'],
  phoneLabel: ['Phone Type', 'Phone 1 Type'],
  otherPhoneLabel: ['Phone 2 Type', 'Phone 3 Type', 'Phone 4 Type', 'Phone 5 Type'],
  type: ['Lifecycle Stage', 'Contact Type', 'Type'],
  city: ['City', 'Town', 'Stadt', 'Ort'],
  companyName: ['Company Name', 'Company', 'Business Name', 'Organization', 'Organisation', 'Account Name', 'Firma'],
  dateOfBirth: ['Date of Birth', 'Birthday', 'Birth Date', 'Birthdate', 'DOB', 'Geburtstag'],
  source: ['Source', 'Lead Source', 'Original Source', 'Contact Source'],
  timeZone: ['Time Zone', 'Timezone'],
  'address.street': ['Street Address', 'Street', 'Address', 'Address 1', 'Address Line 1', 'Address1', 'Straße', 'Strasse', 'Street Address 1', 'Street Address 2'],
  'address.postalCode': ['Postal Code', 'Postcode', 'Zip', 'Zip Code', 'ZIP / Postal Code', 'PLZ', 'Postleitzahl'],
  'address.region': ['State/Region', 'State', 'Region', 'Province', 'County', 'State or Province', 'Bundesland'],
  'address.country': ['Country/Region', 'Country', 'Land'],
  tags: ['Tags', 'Tag', 'Labels'],
};

const contactsList = { ...contactKind, defaultColumns: ['phone', 'email', 'companyName', 'createdAt', 'lastActivityAt', 'tags'] };
const SINCE = ['lastActivityAt'] as const;

export function ContactsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/contacts' });
  const api = useOptionalApi();
  const { t } = useApp();
  if (!api) return <ModulePage module="contacts" />;
  const standard = [
    { key: 'fullName', label: t('crm.import.fullName'), aliases: HEADER_ALIASES['fullName'] ?? [], unless: ['firstName', 'lastName'] },
    ...CONTACT_COLUMNS.map((key) => {
      const field = contactKind.standardFields.find((f) => f.key === key);
      return { key, label: field ? t(field.label) : t('crm.import.timeZone'), aliases: HEADER_ALIASES[key] ?? [], ...(key === 'dateOfBirth' ? { date: true as const } : {}) };
    }),
    ...IMPORT_ONLY.map((target) => ({ key: target.key, label: t(target.label), aliases: HEADER_ALIASES[target.key] ?? [], ...('standsInFor' in target ? { standsInFor: target.standsInFor } : {}) })),
    ...IMPORT_DND.map(({ key, channel }) => ({ key, label: t('crm.import.dnd', { channel: t(channel) }), channel: t(channel), optOut: true as const })),
  ];
  return (
    <RecordList
      key={subAccountId}
      kind={contactsList}
      subAccountId={subAccountId}
      sinceColumns={SINCE}
      rowLead={(row) => <RecordAvatar row={row} name={contactKind.name(row) || t('records.unnamed')} size={22} />}
      actions={
        <ListActions
          kind={contactKind}
          subAccountId={subAccountId}
          duplicatesPath="contacts/duplicates"
          importConfig={{
            kind: 'contact',
            tools: { start: 'contacts.import.start', check: 'contacts.import.check', get: 'contacts.import.get' },
            rowResults: true,
            standard,
            options: 'contacts',
            newFields: true,
            refresh: ['contacts.list', 'contacts.get', 'tags.list', 'custom-fields.list', 'memberships.visits.list'],
            title: t('crm.import.title', { records: t('records.contact.many') }),
          }}
        />
      }
      bulkActions={(bulk) => <ListBulkActions kind={contactKind} subAccountId={subAccountId} bulk={bulk} lead={['firstName', 'lastName']} allowed={(key) => EXPORTABLE.has(key) || !contactKind.standardFields.some((f) => f.key === key)} />}
    />
  );
}
