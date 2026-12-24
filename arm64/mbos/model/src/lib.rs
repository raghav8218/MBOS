#![no_std]
//! MBOS document model for the ARM64 profile: the semantic rules shared by the
//! authoritative service (`modeld`) and its clients. Pure: no syscalls, no I/O,
//! host-tested with `cargo test -p mbos-model` in the staged workspace.
//!
//! * [`capability`]: the Linux broker's grant predicate, the same source file.
//! * [`next_revision`]: authorization, revision precondition and overflow for one edit.
//! * [`store`]: objects with immutable revisions, rebuilt only from the journal.
//! * [`baseline`]: named exact configurations, compared and restored (ADR-0029).
//! * [`journal`]: hash-chained record framing and crash recovery.
//! * [`proto`]: the bounded client/service wire format.
extern crate alloc;

pub mod acl;
pub mod agent;
pub mod baseline;
pub mod bundle;
pub mod capability;
pub mod codec;
#[cfg(test)]
mod conformance;
pub mod governance;
pub mod graph;
pub mod guide;
pub mod journal;
pub mod password;
pub mod preview;
pub mod proto;
pub mod review;
pub mod schema;
pub mod semantic;
pub mod store;
pub mod trace;
pub mod vault;

use capability::{Grant, Operation, Request, permits};

/// Largest document text (bytes of UTF-8). It travels in parts of at most
/// [`proto::CHUNK`] bytes, since a channel message holds at most 64 KiB.
pub const MAX_TEXT: usize = 1024 * 1024;
/// Largest journal (bytes). Replay holds the whole journal and every revision in memory, so
/// this bounds the service's memory too; a commit past it is refused (`Exhausted`).
pub const MAX_JOURNAL: u64 = 64 * 1024 * 1024;

/// The end of the journal, and as much of the memory budget, kept for what lets persons in
/// and out and the owner act: nobody's documents can lock everyone out (ADR-0030).
pub const RESERVED: u64 = 1024 * 1024;

/// Whether a frame of `frame` bytes appended at `end` keeps the journal within
/// [`MAX_JOURNAL`].
pub fn journal_room(end: u64, frame: usize) -> bool {
    end.checked_add(frame as u64)
        .is_some_and(|e| e <= MAX_JOURNAL)
}
/// Longest path a request may name (a backup to restore).
pub const MAX_PATH: usize = 1024;
/// Largest document name (bytes of UTF-8).
pub const MAX_NAME: usize = 128;
/// The principal of the documents the system ships (the built-in guide); no app is bound
/// to it.
pub const SYSTEM: u32 = 1;

/// Canonical resource name, scoped to one object, not the document type.
pub fn resource(id: u64) -> [u8; 16] {
    let mut name = [b'0'; 16];
    for (i, b) in name.iter_mut().enumerate() {
        *b = b"0123456789abcdef"[((id >> (60 - 4 * i)) & 15) as usize];
    }
    name
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    Denied,
    Conflict,
    Exhausted,
    NotFound,
    /// The service refuses changes: its journal could not be written or verified.
    Unavailable,
}

/// Identity is supplied by trusted transport, never decoded from a client message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub principal: u32,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit<'a> {
    pub id: u64,
    pub expected: u64,
    pub text: &'a str,
}

/// Whether `session` may perform `op` on object `id` under `grant` (policy generation `active`).
pub fn authorized(id: u64, op: Operation, session: Session, grant: Grant<'_>, active: u64) -> bool {
    let name = resource(id);
    let Ok(name) = core::str::from_utf8(&name) else {
        return false;
    };
    permits(
        grant,
        Request {
            principal: session.principal,
            resource: name,
            operation: op,
            generation: session.generation,
        },
        active,
    )
}

/// Called by the authoritative service before durable append. The caller must
/// serialize validation and commit, and obtain grant/session from trusted handles.
/// A successful return is a proposed revision, not a durable write.
pub fn next_revision(
    edit: Edit<'_>,
    id: u64,
    current: u64,
    session: Session,
    grant: Grant<'_>,
    active: u64,
) -> Result<u64, Error> {
    if !authorized(id, Operation::Write, session, grant, active) {
        return Err(Error::Denied);
    }
    if edit.id == 0 || edit.id != id || edit.text.len() > MAX_TEXT {
        return Err(Error::Malformed);
    }
    if edit.expected != current {
        return Err(Error::Conflict);
    }
    current.checked_add(1).ok_or(Error::Exhausted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_has_room_up_to_its_limit_only() {
        assert!(journal_room(0, 100));
        assert!(journal_room(MAX_JOURNAL - 100, 100));
        assert!(!journal_room(MAX_JOURNAL - 99, 100));
        assert!(!journal_room(u64::MAX, 1));
    }
    const SESSION: Session = Session {
        principal: 1,
        generation: 7,
    };
    const GRANT: Grant<'static> = Grant {
        principal: 1,
        resource: "0000000000000008",
        operation: Operation::Write,
        generation: 7,
    };
    fn edit(id: u64, expected: u64, text: &str) -> Edit<'_> {
        Edit { id, expected, text }
    }
    #[test]
    fn create_and_edit() {
        assert_eq!(
            next_revision(edit(8, 0, "Caffè — note"), 8, 0, SESSION, GRANT, 7),
            Ok(1)
        );
        assert_eq!(
            next_revision(edit(8, 1, "updated"), 8, 1, SESSION, GRANT, 7),
            Ok(2)
        );
    }
    #[test]
    fn stale_edit_and_wrong_object() {
        assert_eq!(
            next_revision(edit(8, 1, "t"), 8, 2, SESSION, GRANT, 7),
            Err(Error::Conflict)
        );
        assert_eq!(
            next_revision(edit(8, 1, "t"), 9, 1, SESSION, GRANT, 7),
            Err(Error::Denied)
        );
    }
    #[test]
    fn wrong_principal_operation_and_revocation() {
        let e = edit(8, 1, "t");
        for (s, g, a) in [
            (
                Session {
                    principal: 2,
                    ..SESSION
                },
                GRANT,
                7,
            ),
            (
                SESSION,
                Grant {
                    operation: Operation::Read,
                    ..GRANT
                },
                7,
            ),
            (SESSION, GRANT, 8),
            (
                SESSION,
                Grant {
                    resource: "other",
                    ..GRANT
                },
                7,
            ),
        ] {
            assert_eq!(next_revision(e, 8, 1, s, g, a), Err(Error::Denied));
        }
    }
    #[test]
    fn limits() {
        let long = alloc::string::String::from_utf8(alloc::vec![b'x'; MAX_TEXT + 1]).unwrap();
        assert_eq!(
            next_revision(edit(8, 0, &long), 8, 0, SESSION, GRANT, 7),
            Err(Error::Malformed)
        );
        assert_eq!(
            next_revision(edit(8, u64::MAX, ""), 8, u64::MAX, SESSION, GRANT, 7),
            Err(Error::Exhausted)
        );
    }
}
