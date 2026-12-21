// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod events;
mod receipts;
mod relay;
mod snapshot;
mod undo;

pub use events::{BusinessEvent, ChangeNotice, EventBody, OutboxEvent, read_events};
pub use receipts::{
    Applied, EventRef, OUTBOX_RETENTION_MS, RECEIPT_RETENTION_MS, RETENTION_KEY_OUTBOX, RETENTION_KEY_RECEIPTS, apply_once, in_transaction, prune_outbox, prune_receipts, record_receipt, within_retention,
};
#[cfg(feature = "harness")]
pub use relay::RelayHarness;
pub use relay::{Connect, Hook, PollResult, Publish, RelayOptions, Signal, SnapshotRelay, outbox_changed, settle_relays};
pub use snapshot::{MAX_SEQ, RowPosition, Snapshot, parse_snapshot, range_start, xip_literal};
pub use undo::{UndoLine, unchanged_since};
