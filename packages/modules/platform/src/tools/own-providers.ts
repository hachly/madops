// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type OwnProviderName = 'twilio' | 'telnyx' | 'sip' | 'amazon-ses' | 'mailgun' | 'sendgrid';

export interface OwnCarrierLine {
  number: string;
  abilities: ('sms' | 'mms' | 'voice')[];
  messagingProfileId?: string;
  voiceConnectionId?: string;
}

export type OwnProviderVerdict = { ok: true; numbers: string[]; lines?: OwnCarrierLine[]; events?: { provider: string; account: string; secret: string }; host?: string } | { ok: false; reason: string };

export interface OwnProviderService {
  verify(kind: 'email' | 'phone', provider: OwnProviderName, keys: Readonly<Record<string, string>>, subAccountId: string | null): Promise<OwnProviderVerdict>;
  forget?(provider: OwnProviderName, subAccountId: string | null): Promise<void>;
}
