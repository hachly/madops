// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface OutsideProvider {
  includesGoogleMeet?: boolean;
  connectMailbox?(mailboxId: string, userId: string, place: { accountId: string; subAccountId: string }): Promise<{ account: string; calendars: { id: string; name: string }[] }>;
  kind: 'calendar' | 'video';
  connect(
    code: string,
    userId: string,
    sign?: { state: string; redirectUri: string; place: { accountId: string; subAccountId: string } },
  ): Promise<{
    meetAccount?: string;
    account: string;
    calendars: { id: string; name: string }[];
    direction?: { version: number; givenAt: string };
  }>;
  approvalUrl?(state: string, redirectUri: string, userId: string, place?: { accountId: string; subAccountId: string }): string | Promise<string>;
  busy?(account: string, calendarIds: readonly string[], from: string, to: string): Promise<OutsideEvent[]>;
  push?(account: string, calendarId: string, event: { ourId: string; title: string; start: string; end: string; videoUrl?: string; private?: boolean }, options?: { again?: boolean }): Promise<{ eventId: string }>;
  remove?(account: string, calendarId: string, ourId: string): Promise<void>;
  meeting?(account: string, booking: { bookingId: string; title: string; start: string; end: string }, options?: { again?: boolean }): Promise<{ id: string; url: string }>;
  moveMeeting?(account: string, meeting: { bookingId: string; url: string; title: string; start: string; end: string }): Promise<void>;
  endMeeting?(account: string, meeting: { bookingId: string; url: string }): Promise<void>;
  onNotice?(listener: (notice: { account: string; userId: string; eventId: string | null; revoked: boolean }) => void | Promise<void>): () => void;
  release?(account: string): Promise<void>;
  spend?(code: string): Promise<void>;
  forSubAccount?(subAccountId: string): OutsideProvider;
}

export interface OutsideEvent {
  id: string;
  calendarId: string;
  start: string;
  end: string;
  title?: string | null;
  copy?: 'moved' | 'deleted';
}
