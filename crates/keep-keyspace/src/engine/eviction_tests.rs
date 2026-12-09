use super::*;
use crate::persistence::blob_store::BlobStore;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::thread;
use tempfile::TempDir;

// Tests for engine/eviction.rs (#348). They pin the current behavior; no code changes.

#[test]
fn estimate_value_size_covers_every_variant() {
    assert_eq!(Shard::estimate_value_size(&KvValue::Int(1)), 8);
    assert_eq!(Shard::estimate_value_size(&KvValue::Float(1.5)), 8);
    assert_eq!(
        Shard::estimate_value_size(&KvValue::Decimal(rust_decimal::Decimal::new(1, 0))),
        16
    );
    assert_eq!(
        Shard::estimate_value_size(&KvValue::String("abc".to_string())),
        27
    );
    assert_eq!(Shard::estimate_value_size(&KvValue::Bytes(vec![0; 10])), 34);
    assert_eq!(
        Shard::estimate_value_size(&KvValue::List(vec![KvValue::Int(1)])),
        32
    );

    let mut map = HashMap::new();
    map.insert("k".to_string(), KvValue::Int(1));
    assert_eq!(Shard::estimate_value_size(&KvValue::Map(map)), 57);

    let mut set = HashSet::new();
    set.insert("ab".to_string());
    assert_eq!(Shard::estimate_value_size(&KvValue::Set(set)), 50);

    let mut zset = BTreeMap::new();
    zset.insert("ab".to_string(), 1.0);
    assert_eq!(Shard::estimate_value_size(&KvValue::SortedSet(zset)), 58);

    assert_eq!(Shard::estimate_value_size(&KvValue::Null), 0);
}

#[test]
fn sample_eviction_candidate_picks_lru_and_lfu() {
    let empty = Shard::new();
    assert!(empty.get_lru_key(false).is_none());
    assert!(empty.get_lfu_key(false).is_none());

    let shard = Shard::new();
    shard.setnx("x".to_string(), KvValue::Int(1), None);
    // getex without ttl or persist takes the read path and touches the entry
    shard.getex("x", None, false);
    shard.setnx(
        "y".to_string(),
        KvValue::Int(2),
        Some(Duration::from_secs(60)),
    );
    shard.setnx("z".to_string(), KvValue::Int(3), None);

    // x has the oldest access stamp (its touch came before y and z were created): LRU is x.
    // x has the most accesses (2) and y, z have 1 each; the older stamp breaks the tie: LFU is y.
    assert_eq!(shard.get_lru_key(false), Some("x".to_string()));
    assert_eq!(shard.get_lfu_key(false), Some("y".to_string()));
    // volatile-only sees only the key with a TTL
    assert_eq!(shard.get_lru_key(true), Some("y".to_string()));

    // an expired key is skipped, even when it is the oldest
    let expiring = Shard::new();
    expiring.set_entry(
        "dead".to_string(),
        Entry::new(KvValue::Int(1), Some(Duration::from_millis(1))),
    );
    thread::sleep(Duration::from_millis(5));
    expiring.setnx("live".to_string(), KvValue::Int(2), None);
    assert_eq!(expiring.get_lru_key(false), Some("live".to_string()));

    // only strings and bytes of 128 bytes or more can spill
    let big_string = Shard::new();
    big_string.setnx("s".to_string(), KvValue::String("a".repeat(128)), None);
    let candidate = big_string
        .sample_eviction_candidate(false, false, usize::MAX)
        .unwrap();
    assert!(candidate.can_spill);

    let small_string = Shard::new();
    small_string.setnx("s".to_string(), KvValue::String("a".repeat(127)), None);
    let candidate = small_string
        .sample_eviction_candidate(false, false, usize::MAX)
        .unwrap();
    assert!(!candidate.can_spill);

    let big_bytes = Shard::new();
    big_bytes.setnx("b".to_string(), KvValue::Bytes(vec![0u8; 128]), None);
    assert!(
        big_bytes
            .sample_eviction_candidate(false, false, usize::MAX)
            .unwrap()
            .can_spill
    );
}

#[test]
fn eviction_policy_names_round_trip() {
    let names = [
        ("allkeys-lru", EvictionPolicy::AllKeysLru),
        ("lru", EvictionPolicy::AllKeysLru),
        (" LRU ", EvictionPolicy::AllKeysLru),
        ("volatile-lru", EvictionPolicy::VolatileLru),
        ("allkeys-lfu", EvictionPolicy::AllKeysLfu),
        ("lfu", EvictionPolicy::AllKeysLfu),
        ("noeviction", EvictionPolicy::NoEviction),
        ("none", EvictionPolicy::NoEviction),
    ];
    for (name, policy) in names {
        assert_eq!(EvictionPolicy::from_str_name(name), Some(policy), "{name}");
    }
    assert_eq!(EvictionPolicy::from_str_name("bogus"), None);

    for policy in [
        EvictionPolicy::AllKeysLru,
        EvictionPolicy::VolatileLru,
        EvictionPolicy::AllKeysLfu,
        EvictionPolicy::NoEviction,
    ] {
        assert_eq!(EvictionPolicy::from_str_name(policy.as_str()), Some(policy));
    }
    assert_eq!(EvictionPolicy::default(), EvictionPolicy::AllKeysLru);
}

#[test]
fn try_spill_key_returns_false_for_unspillable_entries() {
    let temp_dir = TempDir::new().unwrap();
    let store = BlobStore::new(temp_dir.path(), 1, 0).unwrap();
    let shard = Shard::new();

    shard.setnx("s".to_string(), KvValue::Bytes(vec![1u8; 200]), None);
    assert!(shard.try_spill_key("s", &store));
    // already spilled
    assert!(!shard.try_spill_key("s", &store));
    // missing key
    assert!(!shard.try_spill_key("missing", &store));
    // not a string or bytes value
    shard.setnx("n".to_string(), KvValue::Int(1), None);
    assert!(!shard.try_spill_key("n", &store));
    // expired key
    shard.set_entry(
        "e".to_string(),
        Entry::new(KvValue::Bytes(vec![2u8; 8]), Some(Duration::from_millis(1))),
    );
    thread::sleep(Duration::from_millis(5));
    assert!(!shard.try_spill_key("e", &store));
}

fn fill_with_ttl_ints(engine: &KvEngine, count: usize) -> Result<(), KvError> {
    for i in 0..count {
        let key = KvKey::new(format!("k{i}")).unwrap();
        engine.set(&key, KvValue::Int(i as i64), Some(Duration::from_secs(600)))?;
    }
    Ok(())
}

#[test]
fn eviction_loop_evicts_under_maxmemory_for_each_policy() {
    for policy in [
        EvictionPolicy::AllKeysLru,
        EvictionPolicy::VolatileLru,
        EvictionPolicy::AllKeysLfu,
    ] {
        let engine = KvEngine::with_shards(4);
        assert_eq!(engine.used_disk_bytes(), 0, "no blob store: no disk bytes");
        engine.set_eviction_policy(policy);
        assert_eq!(engine.get_eviction_policy(), policy);

        // each Int entry costs about 75 bytes of RAM; the limit is checked before each write
        engine.set_maxmemory(1000);
        fill_with_ttl_ints(&engine, 40).unwrap();

        assert!(engine.evicted_keys() > 0, "{policy:?} evicted nothing");
        assert!(engine.len() < 40, "{policy:?} kept every key");
        assert!(
            engine.estimate_memory() < 1000 + 80,
            "{policy:?} memory {} is above the limit",
            engine.estimate_memory()
        );
    }
}

#[test]
fn noeviction_policy_refuses_writes_over_maxmemory() {
    let engine = KvEngine::with_shards(2);
    engine.set_eviction_policy(EvictionPolicy::NoEviction);
    engine.set_maxmemory(200);

    let mut refused = false;
    for i in 0..10 {
        let key = KvKey::new(format!("n{i}")).unwrap();
        match engine.set(&key, KvValue::Int(1), None) {
            Ok(()) => {}
            Err(KvError::OutOfMemory) => {
                refused = true;
                break;
            }
            Err(other) => panic!("unexpected error {other:?}"),
        }
    }
    assert!(refused, "noeviction must refuse a write over the limit");
    assert_eq!(engine.evicted_keys(), 0);
}

#[test]
fn eviction_loop_spills_before_it_evicts_with_blob_store() {
    let temp_dir = TempDir::new().unwrap();
    // spill threshold 4096: a 5000-byte write goes straight to disk
    let store = Arc::new(BlobStore::new(temp_dir.path(), 4096, 0).unwrap());
    let engine = KvEngine::with_shards(4);
    engine.enable_blob_store(store);
    engine.set_maxmemory(1000);

    engine
        .set(
            &KvKey::new("huge").unwrap(),
            KvValue::Bytes(vec![3u8; 5000]),
            None,
        )
        .unwrap();
    assert_eq!(engine.spilled_keys(), 1);

    // 200-byte payloads can spill: under pressure the loop spills them before it evicts
    for i in 0..10 {
        let key = KvKey::new(format!("b{i}")).unwrap();
        engine
            .set(&key, KvValue::Bytes(vec![i as u8; 200]), None)
            .unwrap();
    }
    assert!(
        engine.spilled_keys() > 1,
        "the loop must spill under pressure"
    );
    assert!(engine.used_disk_bytes() > 0);
}

#[test]
fn try_spill_key_returns_false_when_the_blob_cannot_be_written() {
    // quota: 100 bytes allowed, the 200-byte value does not fit (store_value returns None)
    let quota_dir = TempDir::new().unwrap();
    let quota_store = BlobStore::new(quota_dir.path(), 1, 100).unwrap();
    let shard = Shard::new();
    shard.setnx("q".to_string(), KvValue::Bytes(vec![1u8; 200]), None);
    assert!(!shard.try_spill_key("q", &quota_store));

    // I/O: the blob directory is gone, so the write fails and the value stays in RAM
    let io_dir = TempDir::new().unwrap();
    let io_store = BlobStore::new(io_dir.path(), 1, 0).unwrap();
    std::fs::remove_dir_all(io_dir.path().join("blobs")).unwrap();
    shard.setnx("io".to_string(), KvValue::Bytes(vec![2u8; 200]), None);
    assert!(!shard.try_spill_key("io", &io_store));
    assert_eq!(
        shard.get("io").unwrap().value,
        KvValue::Bytes(vec![2u8; 200])
    );
}

#[test]
fn volatile_policy_without_ttl_keys_refuses_writes() {
    let engine = KvEngine::with_shards(2);
    engine.set_eviction_policy(EvictionPolicy::VolatileLru);
    engine.set_maxmemory(200);

    let mut refused = false;
    for i in 0..10 {
        let key = KvKey::new(format!("v{i}")).unwrap();
        match engine.set(&key, KvValue::Int(1), None) {
            Ok(()) => {}
            Err(KvError::OutOfMemory) => {
                refused = true;
                break;
            }
            Err(other) => panic!("unexpected error {other:?}"),
        }
    }
    assert!(refused, "volatile-lru has no candidate without a TTL");
    assert_eq!(engine.evicted_keys(), 0);
}

#[test]
fn eviction_keeps_a_candidate_whose_key_is_not_a_valid_key() {
    // an imported key "" is not a valid KvKey: the loop cannot delete it
    let engine = KvEngine::with_shards(1);
    let mut map = HashMap::new();
    map.insert(String::new(), Entry::new(KvValue::Int(1), None));
    assert!(engine.import_shard(0, map));
    engine.set_maxmemory(50);

    let result = engine.set(&KvKey::new("x").unwrap(), KvValue::Int(1), None);
    assert!(matches!(result, Err(KvError::OutOfMemory)));
    assert_eq!(engine.evicted_keys(), 0);
    assert_eq!(engine.len(), 1);
}

#[test]
fn eviction_probe_stops_after_sixteen_busy_shards() {
    // 32 shards and a 2000-byte limit keep about 26 keys, which fill more than 16 shards
    for policy in [EvictionPolicy::AllKeysLru, EvictionPolicy::AllKeysLfu] {
        let engine = KvEngine::with_shards(32);
        engine.set_eviction_policy(policy);
        engine.set_maxmemory(2000);
        for i in 0..120 {
            let key = KvKey::new(format!("p{i}")).unwrap();
            engine
                .set(&key, KvValue::Int(i), Some(Duration::from_secs(600)))
                .unwrap();
        }
        assert!(engine.evicted_keys() > 0, "{policy:?} evicted nothing");
    }
}

#[test]
fn eviction_without_blob_store_deletes_large_values() {
    // a 200-byte value can spill, but with no blob store the loop deletes it
    let engine = KvEngine::with_shards(1);
    // "big" costs about 291 bytes of RAM, so the second write is over this limit
    engine.set_maxmemory(200);
    engine
        .set(
            &KvKey::new("big").unwrap(),
            KvValue::Bytes(vec![1u8; 200]),
            None,
        )
        .unwrap();
    engine
        .set(&KvKey::new("next").unwrap(), KvValue::Int(1), None)
        .unwrap();
    assert_eq!(engine.evicted_keys(), 1);
    assert!(engine.get(&KvKey::new("big").unwrap()).is_none());
    assert_eq!(engine.spilled_keys(), 0);
}

#[test]
fn entry_with_timestamps_keeps_the_given_version() {
    let created = Instant::now();
    let entry = Entry::with_timestamps(KvValue::Int(7), created, None, 9);
    assert_eq!(entry.value, KvValue::Int(7));
    assert_eq!(entry.version, 9);
    assert_eq!(entry.created_at, created);
    assert!(entry.expires_at.is_none());
}
