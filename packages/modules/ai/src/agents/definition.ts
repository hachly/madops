// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export function agentReach(tools: readonly string[], hasKnowledge: boolean): string[] {
  const reach = new Set(tools);
  reach.add('live-ai-agents.handoff');
  if (hasKnowledge) reach.add('knowledge-bases.search');
  if (reach.has('calendars.bookings.create') || reach.has('calendars.bookings.reschedule')) reach.add('calendars.slots.list');
  if (tools.includes('calendars.bookings.reschedule') || tools.includes('calendars.bookings.cancel')) reach.add('calendars.bookings.list');
  if (reach.has('calendars.bookings.create')) reach.add('calendars.bookings.details-link');
  if (reach.has('calendars.bookings.create')) reach.add('calendars.bookings.reschedule');
  return [...reach];
}
