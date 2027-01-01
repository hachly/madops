// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Json } from './api.ts';

export interface MadopsEvent {
  value: string;
  name: string;
  about: string;
  module: 'Contacts' | 'Opportunities' | 'Tasks' | 'Conversations' | 'Calendars' | 'Payments' | 'Sites';
  data: Json;
}

const id = (n: number): string => `0190a4b2-7c3d-7e4f-8a5b-${String(n).padStart(12, '0')}`;

const contact = { id: id(1), kind: 'contact', firstName: 'Ada', lastName: 'Example', email: 'ada@example.com', phone: '+12025550143', type: 'lead', companyName: null, city: null, source: 'webinar', ownerId: null, tagIds: [id(17)], fields: {} };
const opportunity = { id: id(2), kind: 'opportunity', name: 'New kitchen', pipelineId: id(3), stageId: id(4), contactId: id(1), status: 'open', ownerId: null, tagIds: [], fields: {} };
const task = { id: id(5), kind: 'task', title: 'Call Ada back', description: '', done: false, priority: 'normal', dueAt: '2027-01-15T09:00:00.000Z', assigneeIds: [], recordIds: [id(1)], fields: {} };
const appointment = { id: id(8), kind: 'booking', calendarId: id(9), contactId: id(1), title: 'First visit', status: 'booked', start: '2027-01-15T09:00:00.000Z', end: '2027-01-15T09:30:00.000Z', timeZone: 'Europe/London', fields: {} };
const changed = { ...appointment, bookingId: id(8), occurrenceDate: null };

export const EVENTS: readonly MadopsEvent[] = [
  { value: 'contact.created', name: 'Contact Created', about: 'Starts when a Contact is added.', module: 'Contacts', data: contact },
  { value: 'contact.updated', name: 'Contact Updated', about: 'Starts when a Contact changes.', module: 'Contacts', data: contact },
  { value: 'contact.deleted', name: 'Contact Deleted', about: 'Starts when a Contact is deleted.', module: 'Contacts', data: contact },
  { value: 'opportunity.created', name: 'Opportunity Created', about: 'Starts when an Opportunity is added.', module: 'Opportunities', data: opportunity },
  { value: 'opportunity.stage.changed', name: 'Opportunity Stage Changed', about: 'Starts when an Opportunity moves to another stage.', module: 'Opportunities', data: opportunity },
  { value: 'task.created', name: 'Task Created', about: 'Starts when a Task is added.', module: 'Tasks', data: { ...task, done: true, completedAt: '2027-01-14T15:00:00.000Z' } },
  { value: 'task.completed', name: 'Task Completed', about: 'Starts when a Task is completed.', module: 'Tasks', data: { ...task, done: true, completedAt: '2027-01-14T15:00:00.000Z' } },
  {
    value: 'message.received',
    name: 'Message Received',
    about: 'Starts when a Contact writes to you.',
    module: 'Conversations',
    data: { id: id(6), kind: 'message', messageId: id(6), conversationId: id(7), contactId: id(1), channel: 'sms', channelAccountId: id(10), direction: 'inbound', subject: null, body: 'Are you open on Friday?', attachments: 0, receivedAt: '2026-12-01T10:00:00.000Z' },
  },
  {
    value: 'message.sent',
    name: 'Message Sent',
    about: 'Starts when a Contact is sent a message, and also when a message is held back: its status is then blocked.',
    module: 'Conversations',
    data: { id: id(1), kind: 'contact', messageId: id(6), conversationId: id(7), contactId: id(1), channel: 'sms', channelAccountId: id(10), direction: 'outbound', status: 'sent', subject: null, body: 'We are open from 9 to 5.', attachments: 0 },
  },
  { value: 'appointment.booked', name: 'Appointment Booked', about: 'Starts when an Appointment is booked.', module: 'Calendars', data: appointment },
  { value: 'appointment.cancelled', name: 'Appointment Cancelled', about: 'Starts when an Appointment is cancelled.', module: 'Calendars', data: { ...changed, status: 'cancelled' } },
  { value: 'appointment.rescheduled', name: 'Appointment Rescheduled', about: 'Starts when an Appointment moves to another time.', module: 'Calendars', data: { ...changed, previousStart: '2027-01-14T09:00:00.000Z' } },
  { value: 'appointment.status-changed', name: 'Appointment Status Changed', about: "Starts when an Appointment's status changes.", module: 'Calendars', data: { ...changed, status: 'showed' } },
  {
    value: 'invoice.paid',
    name: 'Invoice Paid',
    about: 'Starts when an invoice is paid.',
    module: 'Payments',
    data: { id: id(11), kind: 'invoice', invoiceId: id(11), contactId: id(1), total: { amountMicros: 250000000, currency: 'USD' }, productIds: [] },
  },
  {
    value: 'payment.received',
    name: 'Payment Received',
    about: 'Starts when a payment comes in.',
    module: 'Payments',
    data: { id: id(12), kind: 'payment', paymentId: id(12), contactId: id(1), amount: { amountMicros: 250000000, currency: 'USD' }, paidAt: '2026-12-01T10:00:00.000Z', opportunityId: null },
  },
  {
    value: 'form.submitted',
    name: 'Form Submitted',
    about: 'Starts when someone sends in a form.',
    module: 'Sites',
    data: { id: id(13), kind: 'form-submission', submissionId: id(13), formId: id(14), formKind: 'form', contactId: id(1), page: '/contact', submittedAt: '2026-12-01T10:00:00.000Z', answers: { firstName: 'Ada', email: 'ada@example.com' } },
  },
];

export const sampleOf = (event: MadopsEvent): Json => ({ id: id(15), event: event.value, version: '2026-11-01', occurredAt: '2026-12-01T10:00:00.000Z', subAccountId: id(16), data: event.data });
