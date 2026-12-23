//! Desktop persons and per-object permissions (ADR-0027), derived from journal records by
//! [`crate::store::Store::apply`] like every other state.
//!
//! * An object's **owner** is the principal of its first revision; it never changes.
//! * With no account in the journal everything is readable and writable as before
//!   (single-user journals written before ADR-0027).
//! * Otherwise: the owner reads and writes; a share gives read, or read and write ("edit");
//!   objects of [`SYSTEM`] (the built-in guide) are read by everyone and written by an
//!   administrator; the administrator flag grants nothing else.

use alloc::collections::BTreeMap;
use alloc::string::String;

use crate::SYSTEM;

/// The principal of the first account (the one every pre-ADR-0027 desktop record carries).
pub const FIRST_PRINCIPAL: u32 = 1000;
/// Longest person name (bytes of UTF-8).
pub const MAX_PERSON: usize = 32;
/// Consecutive failures before logins are delayed.
pub const FREE_FAILURES: u32 = 5;
const DELAY_NS: u64 = 30_000_000_000;
const MAX_DELAY_NS: u64 = 15 * 60_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub admin: bool,
    pub enabled: bool,
    /// The administrator who disabled it.
    pub disabled_by: Option<u32>,
    pub salt: [u8; 16],
    pub iterations: u32,
    pub hash: [u8; 32],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Acl {
    pub accounts: BTreeMap<u32, Account>,
    /// `(object, principal) -> edit`.
    pub shares: BTreeMap<(u64, u32), bool>,
    /// Consecutive failed logins (any name) since the last success: one counter, so the
    /// delay says nothing about which names exist.
    pub failures: u32,
    /// The highest principal any record carried or named.
    pub max_principal: u32,
}

/// How long (ns) the next try waits after `failures` consecutive wrong passwords.
pub fn delay(failures: u32) -> u64 {
    if failures < FREE_FAILURES {
        return 0;
    }
    let steps = (failures - FREE_FAILURES).min(5);
    (DELAY_NS << steps).min(MAX_DELAY_NS)
}

/// A displayable person name: 1..=[`MAX_PERSON`] bytes, no control characters, no
/// surrounding spaces.
pub fn valid_person(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PERSON
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

impl Acl {
    /// Whether persons exist at all (the ACL is enforced only then).
    pub fn enforced(&self) -> bool {
        !self.accounts.is_empty()
    }

    pub fn is_admin(&self, principal: u32) -> bool {
        self.accounts
            .get(&principal)
            .is_some_and(|a| a.enabled && a.admin)
    }

    /// The account named `name` (enabled or not), ignoring case.
    pub fn by_name(&self, name: &str) -> Option<(u32, &Account)> {
        let n = name.to_lowercase();
        self.accounts
            .iter()
            .find(|(_, a)| a.name.to_lowercase() == n)
            .map(|(p, a)| (*p, a))
    }

    /// The principal the next account gets.
    pub fn next_principal(&self) -> u32 {
        if self.accounts.is_empty() {
            FIRST_PRINCIPAL
        } else {
            self.max_principal.max(FIRST_PRINCIPAL).saturating_add(1)
        }
    }

    /// Whether `principal` may read (or, with `write`, write) an object owned by `owner`.
    pub fn can(&self, principal: u32, id: u64, owner: u32, write: bool) -> bool {
        if !self.enforced() || principal == owner {
            return true;
        }
        if owner == SYSTEM {
            return !write || self.is_admin(principal);
        }
        self.shares
            .get(&(id, principal))
            .is_some_and(|edit| !write || *edit)
    }

    /// How long (ns) the next login waits after the last failure. The service times it on
    /// its own monotonic clock from that failure (or from its start, after a restart): wall
    /// clock times are not used, so no clock, or one that jumps, cannot lock anyone out.
    pub fn login_delay(&self) -> u64 {
        delay(self.failures)
    }

    pub fn enabled_admins(&self) -> usize {
        self.accounts
            .values()
            .filter(|a| a.enabled && a.admin)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Change, Record, Store};
    use crate::{Error, SYSTEM};

    const ADMIN: u32 = FIRST_PRINCIPAL;
    const LAURA: u32 = FIRST_PRINCIPAL + 1;

    fn rec(principal: u32, change: Change) -> Record {
        Record {
            stamp: None,
            principal,
            change,
        }
    }

    fn account(principal: u32, name: &str, admin: bool) -> Change {
        Change::Account {
            principal,
            name: name.into(),
            admin,
            salt: [1; 16],
            iterations: 1,
            hash: [2; 32],
        }
    }

    fn create(s: &mut Store, by: u32, name: &str) -> u64 {
        let id = s.next_id();
        s.apply(rec(
            by,
            Change::Create {
                id,
                name: name.into(),
                text: "t".into(),
            },
        ))
        .unwrap();
        id
    }

    /// Admin and Laura, a guide object, the admin's Budget and Decisioni.
    fn two_persons() -> (Store, u64, u64, u64) {
        let mut s = Store::default();
        let guide = create(&mut s, SYSTEM, "Guida");
        let budget = create(&mut s, ADMIN, "Budget");
        let decisioni = create(&mut s, ADMIN, "Decisioni");
        s.apply(rec(SYSTEM, account(ADMIN, "Daniele", true)))
            .unwrap();
        s.apply(rec(ADMIN, account(LAURA, "Laura", false))).unwrap();
        (s, guide, budget, decisioni)
    }

    #[test]
    fn single_user_journal_allows_all() {
        let mut s = Store::default();
        let id = create(&mut s, ADMIN, "Note");
        assert!(s.can(4242, id, true) && s.can(ADMIN, id, true));
    }

    #[test]
    fn private_by_default() {
        let (s, _, budget, _) = two_persons();
        assert!(s.can(ADMIN, budget, true));
        assert!(!s.can(LAURA, budget, false) && !s.can(LAURA, budget, true));
        assert!(!s.can(LAURA, 999, false));
    }

    #[test]
    fn read_share_reads_not_writes_and_unshare_removes() {
        let (mut s, _, budget, decisioni) = two_persons();
        let share = |edit| Change::Share {
            id: decisioni,
            to: LAURA,
            edit,
        };
        s.apply(rec(ADMIN, share(false))).unwrap();
        assert!(s.can(LAURA, decisioni, false) && !s.can(LAURA, decisioni, true));
        assert!(!s.can(LAURA, budget, false));
        s.apply(rec(ADMIN, share(true))).unwrap();
        assert!(s.can(LAURA, decisioni, true));
        let unshare = Change::Unshare {
            id: decisioni,
            to: LAURA,
        };
        s.apply(rec(ADMIN, unshare.clone())).unwrap();
        assert!(!s.can(LAURA, decisioni, false));
        assert_eq!(s.apply(rec(ADMIN, unshare)), Err(Error::Malformed));
    }

    #[test]
    fn admin_flag_reads_nothing_private() {
        let (mut s, _, _, _) = two_persons();
        let mine = create(&mut s, LAURA, "Diario");
        assert!(!s.can(ADMIN, mine, false));
    }

    #[test]
    fn system_objects_readable_by_all_writable_by_admin() {
        let (s, guide, _, _) = two_persons();
        assert!(s.can(LAURA, guide, false) && !s.can(LAURA, guide, true));
        assert!(s.can(ADMIN, guide, true));
    }

    #[test]
    fn only_owner_shares_and_never_to_self_or_system() {
        let (mut s, _, budget, _) = two_persons();
        let share = |to| Change::Share {
            id: budget,
            to,
            edit: false,
        };
        assert_eq!(s.apply(rec(LAURA, share(LAURA))), Err(Error::Denied));
        assert_eq!(s.apply(rec(ADMIN, share(ADMIN))), Err(Error::Denied));
        assert_eq!(s.apply(rec(ADMIN, share(SYSTEM))), Err(Error::Denied));
        let missing = Change::Share {
            id: 999,
            to: LAURA,
            edit: false,
        };
        assert_eq!(s.apply(rec(ADMIN, missing)), Err(Error::NotFound));
    }

    #[test]
    fn second_first_account_refused() {
        let (mut s, _, _, _) = two_persons();
        let again = account(s.acl.next_principal(), "Other", true);
        assert_eq!(s.apply(rec(SYSTEM, again)), Err(Error::Malformed));
        let mut fresh = Store::default();
        assert_eq!(
            fresh.apply(rec(SYSTEM, account(ADMIN, "Daniele", false))),
            Err(Error::Malformed),
            "the first account is the administrator"
        );
        assert_eq!(
            fresh.apply(rec(SYSTEM, account(ADMIN + 5, "Daniele", true))),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn non_admin_cannot_add_or_disable() {
        let (mut s, _, _, _) = two_persons();
        let p = s.acl.next_principal();
        assert_eq!(
            s.apply(rec(LAURA, account(p, "Marco", false))),
            Err(Error::Malformed)
        );
        assert_eq!(
            s.apply(rec(LAURA, Change::Disable { principal: ADMIN })),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn last_admin_not_disabled() {
        let (mut s, _, _, _) = two_persons();
        assert_eq!(
            s.apply(rec(ADMIN, Change::Disable { principal: ADMIN })),
            Err(Error::Malformed)
        );
        s.apply(rec(ADMIN, Change::Disable { principal: LAURA }))
            .unwrap();
        assert!(!s.acl.accounts[&LAURA].enabled);
    }

    #[test]
    fn names_unique_case_insensitive_and_valid() {
        let (mut s, _, _, _) = two_persons();
        let p = s.acl.next_principal();
        for bad in ["laura", "DANIELE", "", " x", &"y".repeat(33)] {
            assert_eq!(
                s.apply(rec(ADMIN, account(p, bad, false))),
                Err(Error::Malformed),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn principals_allocated_above_seen() {
        let (mut s, _, _, _) = two_persons();
        create(&mut s, 3001, "governance fixture");
        assert_eq!(s.acl.next_principal(), 3002);
    }

    #[test]
    fn password_only_by_the_person() {
        let (mut s, _, _, _) = two_persons();
        let pw = |principal| Change::Password {
            principal,
            salt: [3; 16],
            iterations: 2,
            hash: [4; 32],
        };
        assert_eq!(s.apply(rec(ADMIN, pw(LAURA))), Err(Error::Malformed));
        s.apply(rec(LAURA, pw(LAURA))).unwrap();
        assert_eq!(s.acl.accounts[&LAURA].iterations, 2);
    }

    #[test]
    fn login_delay_after_five_failures_any_name_and_reset_on_login() {
        let (mut s, _, _, _) = two_persons();
        let at = |t, change| Record {
            stamp: Some(crate::store::Stamp {
                time: t,
                anomaly: false,
                source: "system".into(),
                reason: "".into(),
            }),
            principal: SYSTEM,
            change,
        };
        let failed = |t| at(t, Change::LoginFailed { principal: LAURA });
        for i in 0..3 {
            s.apply(failed(i)).unwrap();
        }
        s.apply(at(3, Change::LoginFailed { principal: 0 }))
            .unwrap();
        assert_eq!(s.acl.login_delay(), 0);
        // The length only: the service times it on its own monotonic clock, so a missing
        // or backward wall clock cannot lock anyone out (journal times are not used).
        s.apply(failed(100)).unwrap();
        assert_eq!(s.acl.login_delay(), DELAY_NS);
        s.apply(failed(200)).unwrap();
        assert_eq!(s.acl.login_delay(), 2 * DELAY_NS);
        for i in 0..20 {
            s.apply(failed(300 + i)).unwrap();
        }
        assert_eq!(s.acl.login_delay(), MAX_DELAY_NS);
        s.apply(at(320, Change::Login { principal: LAURA }))
            .unwrap();
        assert_eq!(s.acl.login_delay(), 0);
        let mut by_laura = at(321, Change::Login { principal: LAURA });
        by_laura.principal = LAURA;
        assert_eq!(
            s.apply(by_laura),
            Err(Error::Malformed),
            "only the service records sessions"
        );
    }

    #[test]
    fn records_round_trip() {
        for c in [
            account(ADMIN, "Daniele", true),
            Change::Password {
                principal: LAURA,
                salt: [9; 16],
                iterations: 60_000,
                hash: [8; 32],
            },
            Change::Disable { principal: LAURA },
            Change::Share {
                id: 7,
                to: LAURA,
                edit: true,
            },
            Change::Unshare { id: 7, to: LAURA },
            Change::Login { principal: LAURA },
            Change::Logout { principal: LAURA },
            Change::LoginFailed { principal: LAURA },
        ] {
            let r = rec(SYSTEM, c);
            assert_eq!(Record::decode(&r.encode()), Ok(r.clone()));
        }
    }

    #[test]
    fn replay_rebuilds_acl() {
        let (s, _, _, decisioni) = two_persons();
        let mut log = alloc::vec::Vec::new();
        let mut t = Store::default();
        t.apply(rec(
            SYSTEM,
            Change::Create {
                id: 1,
                name: "Guida".into(),
                text: "t".into(),
            },
        ))
        .unwrap();
        for (i, name) in [(2, "Budget"), (3, "Decisioni")] {
            log.push(rec(
                ADMIN,
                Change::Create {
                    id: i,
                    name: name.into(),
                    text: "t".into(),
                },
            ));
        }
        log.push(rec(SYSTEM, account(ADMIN, "Daniele", true)));
        log.push(rec(ADMIN, account(LAURA, "Laura", false)));
        for r in log {
            let bytes = r.encode();
            t.apply(Record::decode(&bytes).unwrap()).unwrap();
        }
        assert_eq!(t.acl, s.acl);
        assert!(!t.can(LAURA, decisioni, false));
    }

    #[test]
    fn types_follow_the_acl_missing_objects_allowed_to_none() {
        let (mut s, _, _, _) = two_persons();
        let ty = create(&mut s, ADMIN, "Person");
        s.apply(rec(
            ADMIN,
            Change::DefineSchema {
                id: ty,
                base: 1,
                schema: crate::schema::Schema::from([(
                    "email".into(),
                    crate::schema::Rule {
                        kind: crate::schema::Kind::Text,
                        required: false,
                    },
                )]),
            },
        ))
        .unwrap();
        // A type is an object like any other: its text and history stay its owner's.
        assert!(!s.can(LAURA, ty, false) && !s.can(LAURA, ty, true));
        assert!(!s.can(ADMIN, 999, false) && !s.can(ADMIN, 999, true));
    }

    #[test]
    fn shares_only_to_accounts() {
        let (mut s, _, _, _) = two_persons();
        let id = create(&mut s, LAURA, "Diario");
        for to in [u32::MAX, 5000] {
            assert_eq!(
                s.apply(rec(
                    LAURA,
                    Change::Share {
                        id,
                        to,
                        edit: false
                    }
                )),
                Err(Error::Denied),
                "a share names a person"
            );
        }
        assert_eq!(s.acl.next_principal(), LAURA + 1);
    }
}
