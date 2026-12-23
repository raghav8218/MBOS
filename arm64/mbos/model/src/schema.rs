//! Declarative schemas stored as ordinary, versioned objects in the same journal.
//! Instances pin their schema revision. No implicit migration, no kernel types.
use crate::{
    Error,
    codec::{Reader, Writer},
    semantic::{self, MAX_KEY, MAX_PROPERTIES, Properties, Reference, Value},
    store::Store,
};
use alloc::{collections::BTreeMap, string::String};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Integer,
    Boolean,
    Reference,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub kind: Kind,
    pub required: bool,
}

pub type Schema = BTreeMap<String, Rule>;

pub fn check(schema: &Schema) -> Result<(), Error> {
    if schema.is_empty()
        || schema.len() > MAX_PROPERTIES
        || schema.keys().any(|k| !semantic::valid_key(k))
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

pub fn encode(schema: &Schema, w: &mut Writer) {
    w.u32(schema.len() as u32);
    for (key, rule) in schema {
        let kind = match rule.kind {
            Kind::Text => 1,
            Kind::Integer => 2,
            Kind::Boolean => 3,
            Kind::Reference => 4,
        };
        w.str(key).u8(kind).u8(rule.required as u8);
    }
}

pub fn decode(r: &mut Reader) -> Result<Schema, Error> {
    let n = r.u32()? as usize;
    if n == 0 || n > MAX_PROPERTIES {
        return Err(Error::Malformed);
    }
    let mut schema = Schema::new();
    for _ in 0..n {
        let key = r.str(MAX_KEY)?;
        let kind = match r.u8()? {
            1 => Kind::Text,
            2 => Kind::Integer,
            3 => Kind::Boolean,
            4 => Kind::Reference,
            _ => return Err(Error::Malformed),
        };
        let required = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Error::Malformed),
        };
        if schema.insert(key, Rule { kind, required }).is_some() {
            return Err(Error::Malformed);
        }
    }
    check(&schema)?;
    Ok(schema)
}

/// A schema binding is always pinned and must point at a definition revision.
pub fn validate_instance(
    store: &Store,
    binding: Reference,
    properties: &Properties,
) -> Result<(), Error> {
    if binding.revision == 0 {
        return Err(Error::Malformed);
    }
    let (_, rev) = semantic::resolve(store, binding)?;
    check_fields(rev.schema.as_ref().ok_or(Error::Malformed)?, properties)?;
    semantic::validate(store, properties)
}

/// Whether `properties` are the fields of `schema`, whatever their links lead to.
pub fn check_fields(schema: &Schema, properties: &Properties) -> Result<(), Error> {
    for (key, value) in properties {
        let rule = schema.get(key).ok_or(Error::Malformed)?;
        let kind = match value {
            Value::Text(_) => Kind::Text,
            Value::Integer(_) => Kind::Integer,
            Value::Boolean(_) => Kind::Boolean,
            Value::Reference(_) => Kind::Reference,
        };
        if kind != rule.kind {
            return Err(Error::Malformed);
        }
    }
    if schema
        .iter()
        .any(|(key, rule)| rule.required && !properties.contains_key(key))
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        journal,
        store::{Change, Record},
    };
    fn record(change: Change) -> Record {
        Record {
            stamp: None,
            principal: 2,
            change,
        }
    }
    fn create(id: u64) -> Record {
        record(Change::Create {
            id,
            name: "Object".into(),
            text: "".into(),
        })
    }
    fn definition(required: bool) -> Schema {
        Schema::from([(
            "email".into(),
            Rule {
                kind: Kind::Text,
                required,
            },
        )])
    }
    fn bind(base: u64, rev: u64, properties: Properties) -> Record {
        record(Change::BindSchema {
            id: 2,
            base,
            binding: Reference {
                id: 1,
                revision: rev,
            },
            properties,
        })
    }
    #[test]
    fn pinned_schema_evolution_and_replay() {
        let mut store = Store::default();
        let mut bytes = alloc::vec::Vec::new();
        let mut head = [0; 32];
        for rec in [
            create(1),
            create(2),
            record(Change::DefineSchema {
                id: 1,
                base: 1,
                schema: definition(false),
            }),
            bind(1, 2, Properties::new()),
            record(Change::DefineSchema {
                id: 1,
                base: 2,
                schema: definition(true),
            }),
            record(Change::Properties {
                id: 2,
                base: 2,
                properties: Properties::new(),
            }),
            bind(
                3,
                3,
                Properties::from([("email".into(), Value::Text("a@example.org".into()))]),
            ),
        ] {
            assert_eq!(Record::decode(&rec.encode()), Ok(rec.clone()));
            let (frame, next) = journal::frame(&head, &rec);
            bytes.extend(frame);
            head = next;
            store.apply(rec).unwrap();
        }
        let recovered = journal::replay(&bytes).unwrap();
        assert_eq!(recovered.store, store);
        assert_eq!(
            store
                .get(2)
                .unwrap()
                .at(2)
                .unwrap()
                .binding
                .unwrap()
                .revision,
            2
        );
        assert_eq!(store.get(2).unwrap().latest().binding.unwrap().revision, 3);
        assert_eq!(
            store.apply(record(Change::Properties {
                id: 2,
                base: 4,
                properties: Properties::new()
            })),
            Err(Error::Malformed)
        );
    }
    #[test]
    fn rejects_invalid_bindings_and_schema_properties_without_mutation() {
        let mut store = Store::default();
        store.apply(create(1)).unwrap();
        store.apply(create(2)).unwrap();
        store
            .apply(record(Change::DefineSchema {
                id: 1,
                base: 1,
                schema: definition(true),
            }))
            .unwrap();
        for rec in [
            bind(1, 0, Properties::new()),
            bind(1, 1, Properties::new()),
            bind(1, 2, Properties::new()),
            bind(
                1,
                2,
                Properties::from([("email".into(), Value::Integer(1))]),
            ),
            bind(
                1,
                2,
                Properties::from([
                    ("email".into(), Value::Text("x".into())),
                    ("unknown".into(), Value::Boolean(true)),
                ]),
            ),
            record(Change::DefineSchema {
                id: 2,
                base: 1,
                schema: Schema::new(),
            }),
        ] {
            assert!(store.apply(rec).is_err());
            assert_eq!(store.get(2).unwrap().revision(), 1);
        }
        assert_eq!(
            store.apply(bind(0, 2, Properties::new())),
            Err(Error::Conflict)
        );
    }
    fn restore(id: u64, base: u64, from: u64) -> Record {
        record(Change::Revise {
            id,
            base,
            text: "".into(),
            restored_from: from,
        })
    }
    #[test]
    fn type_identity_is_kept_across_restore_and_migration() {
        let mut store = Store::default();
        for rec in [
            create(1),
            create(2),
            create(3),
            record(Change::DefineSchema {
                id: 1,
                base: 1,
                schema: definition(false),
            }),
            record(Change::DefineSchema {
                id: 3,
                base: 1,
                schema: definition(false),
            }),
            bind(1, 2, Properties::new()),
            record(Change::DefineSchema {
                id: 1,
                base: 2,
                schema: definition(true),
            }),
            bind(
                2,
                3,
                Properties::from([("email".into(), Value::Text("a@example.org".into()))]),
            ),
        ] {
            store.apply(rec).unwrap();
        }
        // Negative: no change below may mutate either object.
        for rec in [
            restore(2, 3, 1), // instance back to untyped
            restore(1, 3, 1), // schema back to plain object
            record(Change::BindSchema {
                id: 2,
                base: 3,
                binding: Reference { id: 3, revision: 2 },
                properties: Properties::new(),
            }),
            record(Change::DefineSchema {
                id: 2,
                base: 3,
                schema: definition(false),
            }),
            record(Change::Properties {
                id: 1,
                base: 3,
                properties: Properties::new(),
            }),
            record(Change::BindSchema {
                id: 1,
                base: 3,
                binding: Reference { id: 3, revision: 2 },
                properties: Properties::new(),
            }),
        ] {
            assert_eq!(store.apply(rec), Err(Error::Malformed));
            assert_eq!(
                (
                    store.get(1).unwrap().revision(),
                    store.get(2).unwrap().revision()
                ),
                (3, 3)
            );
        }
        // Positive: restoring an earlier revision of the same type keeps its own pin.
        assert_eq!(store.apply(restore(2, 3, 2)), Ok((2, 4)));
        let rev = store.get(2).unwrap().latest();
        assert_eq!(rev.binding, Some(Reference { id: 1, revision: 2 }));
        assert!(rev.properties.is_empty());
        assert_eq!(store.apply(restore(1, 3, 2)), Ok((1, 4)));
        assert_eq!(
            store.get(1).unwrap().latest().schema,
            Some(definition(false))
        );
    }
    #[test]
    fn replay_refuses_a_checksummed_record_that_breaks_its_schema() {
        let mut head = [0; 32];
        let mut bytes = alloc::vec::Vec::new();
        for rec in [
            create(1),
            create(2),
            record(Change::DefineSchema {
                id: 1,
                base: 1,
                schema: definition(true),
            }),
            bind(1, 2, Properties::new()), // required field missing, never committed
        ] {
            let (frame, next) = journal::frame(&head, &rec);
            bytes.extend(frame);
            head = next;
        }
        assert!(journal::replay(&bytes).is_err());
    }
}
