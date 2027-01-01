// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface SlackApi {
  exchange(code: string): Promise<{ workspace: string; name?: string; channels: string[]; ids?: Readonly<Record<string, string>>; token: string } | null>;
  post(token: string, channel: string, text: string, button?: { label: string; url: string }): Promise<{ link: string } | { revoked: true }>;
  revoke?(token: string): Promise<void>;
  join?(token: string, channels: Readonly<Record<string, string>>): Promise<void>;
  approvalUrl?(state: string): string;
  signingSecret?: string;
}
