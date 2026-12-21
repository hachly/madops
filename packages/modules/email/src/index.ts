// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type { MailboxService, MailboxSignIn, SendingProvider } from './providers.ts';
export { GMAIL_SEND_NETWORK, MAILBOX_SEND_SEAM, SENDING_SEAM, relayMailboxes, relaySending } from './providers.ts';
export { createSes, type Ses, type SesOptions, type SesSettings } from './ses/ses.ts';
export { createSmtp } from './smtp/smtp.ts';
export { smtpFromEnv, type SmtpSettings } from './smtp/env.ts';
export { platformMailSuppressed } from './platform-mail.ts';
export { signLink } from './tokens.ts';
