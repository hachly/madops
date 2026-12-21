// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface OutgoingEmail {
  from: string;
  to: string[];
  subject: string;
  text: string;
  html: string;
  subAccountId?: string;
  headers?: Readonly<Record<string, string>>;
  attachments?: readonly { fileName: string; contentType: string; contentBase64: string }[];
  key?: string;
}

export interface MailSender {
  name: string;
  address: string;
  logoUrl?: string | null;
  colour?: string;
}
