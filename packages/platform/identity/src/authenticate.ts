// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type KeyEnded } from '@mados/tools';

export type RefusalReason =
  | 'no-token'
  | 'malformed'
  | 'host'
  | 'issuer'
  | 'signature'
  | 'expired'
  | 'client'
  | 'audience'
  | 'subject'
  | 'user'
  | 'brand'
  | 'grant'
  | 'sub-account'
  | 'opaque'
  | 'credential'
  | 'key-revoked'
  | 'key-expired'
  | 'scoped'
  | 'member'
  | 'restore'
  | 'path'
  | 'visitor';

export interface Grant {
  id: string;
  subAccountId: string | null;
}

export interface GrantLookup {
  find(query: { accountId: string; brandId: string; userId: string; clientId: string }): Promise<Grant | null>;
  byId?(query: { accountId: string; brandId: string; userId: string; grantId: string }): Promise<Grant | null>;
}

export type ScopedCredential = ScopedCredentialBase & ({ userId: string; openedAt: number; memberId?: never } | { memberId: string; permissionVersion: number; userId?: never; openedAt?: never });

interface ScopedCredentialBase {
  subAccountId: string;
  tools: readonly string[];
  object: string;
  expiresAt: number;
  origin?: string;
}

export interface ScopedCredentialLookup {
  find(query: { accountId: string; brandId: string; secretHash: string }): Promise<ScopedCredential | null>;
}

export interface PortalMember {
  subAccountId: string;
  contactId: string;
  permissionVersion: number;
  sessionsFrom?: number;
}

export interface MemberLookup {
  find(query: { accountId: string; brandId: string; host: string; subject: string }): Promise<PortalMember | null>;
}

export interface CredentialEnded {
  ended: KeyEnded;
}

export interface Credential {
  appId: string;
  subAccountIds: readonly string[] | null;
  permissionVersion: number;
}

export interface CredentialLookup {
  find(query: { accountId: string; brandId: string; secretHash: string }): Promise<Credential | CredentialEnded | null>;
  findClient?(query: { accountId: string; brandId: string; clientId: string; subAccountId: string | null }): Promise<Credential | null>;
}
