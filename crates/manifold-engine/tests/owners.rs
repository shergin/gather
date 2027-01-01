//! `OwnerSet` by itself.

mod common;

use common::*;
use manifold_engine::*;

const MANY: usize = if cfg!(miri) { 200 } else { 5000 };

#[test]
fn addresses_stay_valid_while_values_are_added() {
    let owners = OwnerSet::new();
    let kept: Vec<(KeptId, &String)> = (0..MANY).map(|n| owners.keep_with_id(n.to_string())).collect();
    for (n, (id, value)) in kept.iter().enumerate() {
        assert_eq!(**value, n.to_string());
        assert!(std::ptr::eq(*value, owners.get::<String>(*id).unwrap()));
    }
}

#[test]
fn a_value_is_found_by_its_number_and_type() {
    let owners = OwnerSet::new();
    let (number, _) = owners.keep_with_id(7u64);
    let (text, _) = owners.keep_with_id("seven");
    assert_eq!(owners.get::<u64>(number), Some(&7));
    assert_eq!(owners.get::<&str>(text), Some(&"seven"));
    assert_eq!(owners.get::<i64>(number), None);
    assert_eq!(owners.get::<u64>(text), None);
}

/// A number from another list that is past the end of this one.
#[test]
fn a_number_that_was_not_handed_out_finds_nothing() {
    let (one, other) = (OwnerSet::new(), OwnerSet::new());
    let ids: Vec<KeptId> = (0..100u8).map(|n| other.keep_with_id(n).0).collect();
    one.keep(1u8);
    assert_eq!(one.get::<u8>(ids[0]), Some(&1));
    assert!(ids[1..].iter().all(|id| one.get::<u8>(*id).is_none()));
}

#[test]
fn every_value_is_dropped_once_with_the_owners() {
    let (owners, drops) = (OwnerSet::new(), Drops::default());
    for _ in 0..100 {
        owners.keep(drops.token());
    }
    assert!(drops.get().iter().all(|count| *count == 0));
    drop(owners);
    assert_eq!(drops.get(), [1; 100]);
}

#[test]
fn several_threads_keep_values_at_once() {
    let (owners, drops) = (OwnerSet::new(), Drops::default());
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let (owners, drops) = (&owners, &drops);
            scope.spawn(move || {
                let kept: Vec<_> = (0..MANY / 4).map(|n| owners.keep_with_id((thread, n, drops.token()))).collect();
                for (n, (id, value)) in kept.iter().enumerate() {
                    assert_eq!((value.0, value.1), (thread, n));
                    assert!(std::ptr::eq(*value, owners.get::<(usize, usize, Token)>(*id).unwrap()));
                }
            });
        }
    });
    drop(owners);
    assert_eq!(drops.get(), vec![1; MANY / 4 * 4]);
}

/// Values are kept in buckets of 8, 64, 512, … places. Each count stops at, before or after
/// the end of one of them.
#[test]
fn values_on_both_sides_of_every_bucket_end_are_kept_and_dropped_once() {
    let counts: &[usize] = if cfg!(miri) { &[7, 8, 9, 71, 72, 73] } else { &[7, 8, 9, 71, 72, 73, 583, 584, 585, 4679, 4680, 4681] };
    for &count in counts {
        let (owners, drops) = (OwnerSet::new(), Drops::default());
        let kept: Vec<(KeptId, &(usize, Token))> = (0..count).map(|n| owners.keep_with_id((n, drops.token()))).collect();
        for (n, (id, value)) in kept.iter().enumerate() {
            assert_eq!(value.0, n);
            assert!(std::ptr::eq(*value, owners.get::<(usize, Token)>(*id).unwrap()));
        }
        let mut addresses: Vec<*const (usize, Token)> = kept.iter().map(|(_, value)| &raw const **value).collect();
        addresses.sort_unstable();
        addresses.dedup();
        assert_eq!(addresses.len(), count);
        assert_eq!(drops.get(), vec![0; count]);
        drop(owners);
        assert_eq!(drops.get(), vec![1; count]);
    }
}
