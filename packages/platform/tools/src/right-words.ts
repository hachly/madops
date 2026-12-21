// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { own } from '@mados/shared';

const MODULE_WORDS: Readonly<Record<string, string>> = {
  account: 'the Account',
  affiliates: 'Affiliates',
  ai: 'AI Agents',
  approvals: 'Approvals',
  apps: 'Apps',
  billing: 'Billing',
  brands: 'Brands',
  builder: 'the builder',
  calendars: 'Calendars',
  campaigns: 'Campaigns',
  'client-plans': 'Client plans',
  clients: 'Sub-accounts',
  companies: 'Companies',
  consent: 'Consent',
  contacts: 'Contacts',
  conversations: 'Conversations',
  'custom-objects': 'Custom objects',
  dashboard: 'Home',
  email: 'Email',
  integrations: 'Integrations',
  keys: 'API keys',
  marketing: 'Marketing',
  media: 'Media',
  memberships: 'Memberships',
  notes: 'Notes',
  notifications: 'Notifications',
  operations: 'Operations',
  'operator-access': 'Operator access',
  opportunities: 'Opportunities',
  payments: 'Payments',
  phone: 'Phone',
  projects: 'Projects',
  rebilling: 'Rebilling',
  reporting: 'Reporting',
  reputation: 'Reputation',
  reselling: 'Reselling',
  roles: 'Roles',
  settings: 'Settings',
  'shared-items': 'Shared items',
  sites: 'Sites',
  snapshots: 'Snapshots',
  tasks: 'Tasks',
  tickets: 'Tickets',
  users: 'Users',
  wallet: 'the Wallet',
  webhooks: 'Webhooks',
  workflows: 'Workflows',
};

export function moduleInWords(module: string): string {
  const known = own(MODULE_WORDS, module);
  if (known !== undefined) return known;
  const words = module.replace(/[-_:]+/g, ' ').trim();
  return words === '' ? module : words.charAt(0).toUpperCase() + words.slice(1);
}

export function rightInWords(module: string, action: string): string {
  const name = moduleInWords(module);
  switch (action) {
    case 'view':
      return `see ${name}`;
    case 'export':
      return `export from ${name}`;
    case 'send':
      return `send from ${name}`;
    case 'manage-settings':
      return module === 'settings' ? 'change Settings' : `change settings in ${name}`;
    default:
      return `${action} in ${name}`;
  }
}
