use super::*;
use rust_decimal::Decimal;
use std::thread;

#[test]
fn dump_entries_reports_the_remaining_ttl() {
    let engine = KvEngine::new();
    engine
        .set(
            &KvKey::new("a").unwrap(),
            KvValue::Int(1),
            Some(Duration::from_secs(60)),
        )
        .unwrap();
    engine
        .set(&KvKey::new("b").unwrap(), KvValue::Int(2), None)
        .unwrap();

    let entries = engine.dump_entries();
    let ttl_of = |name: &str| {
        entries
            .iter()
            .find(|(k, _, _)| k == name)
            .unwrap_or_else(|| panic!("{name} missing from dump_entries"))
            .2
    };
    let a = ttl_of("a").expect("a has a TTL");
    assert!(
        a > Duration::ZERO && a <= Duration::from_secs(60),
        "a ttl {a:?}"
    );
    assert_eq!(ttl_of("b"), None);
}

#[test]
fn test_basic_set_get() {
    let engine = KvEngine::new();
    let key = KvKey::new("test_key").unwrap();

    engine
        .set(&key, KvValue::String("hello".to_string()), None)
        .unwrap();

    let result = engine.get(&key);
    assert_eq!(result, Some(KvValue::String("hello".to_string())));
}

#[test]
fn test_get_nonexistent() {
    let engine = KvEngine::new();
    let key = KvKey::new("nonexistent").unwrap();

    assert_eq!(engine.get(&key), None);
}

#[test]
fn test_delete() {
    let engine = KvEngine::new();
    let key = KvKey::new("to_delete").unwrap();

    engine.set(&key, KvValue::Int(42), None).unwrap();
    assert!(engine.exists(&key));

    assert!(engine.delete(&key));
    assert!(!engine.exists(&key));
}

#[test]
fn test_exists() {
    let engine = KvEngine::new();
    let key = KvKey::new("exists_key").unwrap();

    assert!(!engine.exists(&key));
    engine.set(&key, KvValue::Int(1), None).unwrap();
    assert!(engine.exists(&key));
}

#[test]
fn test_incr_existing() {
    let engine = KvEngine::new();
    let key = KvKey::new("counter").unwrap();

    engine.set(&key, KvValue::Int(10), None).unwrap();

    let result = engine.incr(&key, 5).unwrap();
    assert_eq!(result, 15);

    let result = engine.decr(&key, 3).unwrap();
    assert_eq!(result, 12);
}

#[test]
fn test_incr_nonexistent() {
    let engine = KvEngine::new();
    let key = KvKey::new("new_counter").unwrap();

    let result = engine.incr(&key, 100).unwrap();
    assert_eq!(result, 100);
}

#[test]
fn test_incr_type_mismatch() {
    let engine = KvEngine::new();
    let key = KvKey::new("string_key").unwrap();

    engine
        .set(&key, KvValue::String("not a number".to_string()), None)
        .unwrap();

    let result = engine.incr(&key, 1);
    assert!(matches!(result, Err(KvError::TypeMismatch { .. })));
}

#[test]
fn test_cas_success() {
    let engine = KvEngine::new();
    let key = KvKey::new("cas_key").unwrap();

    engine
        .set(&key, KvValue::String("initial".to_string()), None)
        .unwrap();

    let result = engine
        .cas(
            &key,
            &KvValue::String("initial".to_string()),
            KvValue::String("updated".to_string()),
            None,
        )
        .unwrap();

    assert!(result);
    assert_eq!(
        engine.get(&key),
        Some(KvValue::String("updated".to_string()))
    );
}

#[test]
fn test_cas_failure() {
    let engine = KvEngine::new();
    let key = KvKey::new("cas_key").unwrap();

    engine
        .set(&key, KvValue::String("actual".to_string()), None)
        .unwrap();

    let result = engine
        .cas(
            &key,
            &KvValue::String("wrong_expected".to_string()),
            KvValue::String("new".to_string()),
            None,
        )
        .unwrap();

    assert!(!result);
    assert_eq!(
        engine.get(&key),
        Some(KvValue::String("actual".to_string()))
    );
}

#[test]
fn test_cas_nonexistent() {
    let engine = KvEngine::new();
    let key = KvKey::new("missing").unwrap();

    let result = engine.cas(&key, &KvValue::Int(0), KvValue::Int(1), None);

    assert!(matches!(result, Err(KvError::KeyNotFound(_))));
}

#[test]
fn test_ttl_expiration() {
    let engine = KvEngine::new();
    let key = KvKey::new("ttl_key").unwrap();

    // Set with 10ms TTL
    engine
        .set(&key, KvValue::Int(42), Some(Duration::from_millis(10)))
        .unwrap();

    // Should exist immediately
    assert!(engine.exists(&key));

    // Wait for expiration
    thread::sleep(Duration::from_millis(20));

    // Should be gone
    assert!(!engine.exists(&key));
    assert_eq!(engine.get(&key), None);
}

#[test]
fn test_decimal_value() {
    let engine = KvEngine::new();
    let key = KvKey::new("decimal_key").unwrap();

    let decimal = Decimal::new(12345, 2); // 123.45
    engine.set(&key, KvValue::Decimal(decimal), None).unwrap();

    let result = engine.get(&key);
    assert_eq!(result, Some(KvValue::Decimal(decimal)));
}

#[test]
fn test_concurrent_access() {
    use std::sync::Arc;

    let engine = Arc::new(KvEngine::new());
    let mut handles = vec![];

    // Spawn 10 threads, each incrementing 100 different keys
    for _t in 0..10 {
        let engine = Arc::clone(&engine);
        handles.push(thread::spawn(move || {
            for i in 0..100 {
                let key = KvKey::new(format!("key_{}", i)).unwrap();
                engine.incr(&key, 1).unwrap();
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // Each of 100 keys should have been incremented 10 times
    for i in 0..100 {
        let key = KvKey::new(format!("key_{}", i)).unwrap();
        assert_eq!(engine.get(&key), Some(KvValue::Int(10)));
    }
}

#[test]
fn test_sharding_distribution() {
    let engine = KvEngine::with_shards(16);

    // Insert 1000 keys
    for i in 0..1000 {
        let key = KvKey::new(format!("key_{}", i)).unwrap();
        engine.set(&key, KvValue::Int(i), None).unwrap();
    }

    // Check that keys are distributed across shards
    let mut non_empty_shards = 0;
    for shard in &engine.shards {
        if !shard.is_empty() {
            non_empty_shards += 1;
        }
    }

    // With 1000 keys and 16 shards, we expect most shards to have keys
    assert!(
        non_empty_shards >= 14,
        "Poor distribution: only {} shards have data",
        non_empty_shards
    );
}

#[test]
fn test_cleanup_expired() {
    let engine = KvEngine::new();

    // Add some keys with short TTL
    for i in 0..10 {
        let key = KvKey::new(format!("expire_{}", i)).unwrap();
        engine
            .set(&key, KvValue::Int(i), Some(Duration::from_millis(5)))
            .unwrap();
    }

    // Add some keys without TTL
    for i in 0..10 {
        let key = KvKey::new(format!("persist_{}", i)).unwrap();
        engine.set(&key, KvValue::Int(i), None).unwrap();
    }

    assert_eq!(engine.len(), 20);

    // Wait for expiration
    thread::sleep(Duration::from_millis(10));

    // Cleanup
    let removed = engine.cleanup_expired();
    assert_eq!(removed, 10);
    assert_eq!(engine.len(), 10);
}

#[test]
fn test_setnx_success() {
    let engine = KvEngine::new();
    let key = KvKey::new("setnx_key").unwrap();

    // First SETNX should succeed
    assert!(engine
        .setnx(&key, KvValue::String("value1".to_string()), None)
        .unwrap());

    // Second SETNX should fail (key exists)
    assert!(!engine
        .setnx(&key, KvValue::String("value2".to_string()), None)
        .unwrap());

    // Value should still be the first one
    assert_eq!(
        engine.get(&key),
        Some(KvValue::String("value1".to_string()))
    );
}

#[test]
fn test_setnx_expired() {
    let engine = KvEngine::new();
    let key = KvKey::new("setnx_expired").unwrap();

    // Set with short TTL
    engine
        .setnx(
            &key,
            KvValue::String("old".to_string()),
            Some(Duration::from_millis(10)),
        )
        .unwrap();

    // Wait for expiration
    thread::sleep(Duration::from_millis(20));

    // SETNX should now succeed (expired)
    assert!(engine
        .setnx(&key, KvValue::String("new".to_string()), None)
        .unwrap());
    assert_eq!(engine.get(&key), Some(KvValue::String("new".to_string())));
}

#[test]
fn test_lock_unlock() {
    let engine = KvEngine::new();
    let key = KvKey::new("lock_test").unwrap();

    // Acquire lock
    assert!(engine.lock(&key, "worker-1", Duration::from_secs(30)));

    // Second acquire should fail
    assert!(!engine.lock(&key, "worker-2", Duration::from_secs(30)));

    // Unlock by wrong owner should fail
    let result = engine.unlock(&key, "worker-2");
    assert!(matches!(result, Err(KvError::LockOwnerMismatch { .. })));

    // Unlock by correct owner should succeed
    assert!(engine.unlock(&key, "worker-1").unwrap());

    // Now another worker can acquire
    assert!(engine.lock(&key, "worker-2", Duration::from_secs(30)));
}

#[test]
fn test_lock_expiration() {
    let engine = KvEngine::new();
    let key = KvKey::new("lock_expire").unwrap();

    // Acquire with short TTL
    assert!(engine.lock(&key, "worker-1", Duration::from_millis(10)));

    // Wait for expiration
    thread::sleep(Duration::from_millis(20));

    // Another worker can now acquire (lock expired)
    assert!(engine.lock(&key, "worker-2", Duration::from_secs(30)));
}

#[test]
fn test_extend_lock() {
    let engine = KvEngine::new();
    let key = KvKey::new("lock_extend").unwrap();

    // Acquire lock
    assert!(engine.lock(&key, "worker-1", Duration::from_millis(50)));

    // Extend by wrong owner should fail
    let result = engine.extend_lock(&key, "worker-2", Duration::from_secs(30));
    assert!(matches!(result, Err(KvError::LockOwnerMismatch { .. })));

    // Extend by correct owner should succeed
    assert!(engine
        .extend_lock(&key, "worker-1", Duration::from_secs(30))
        .unwrap());

    // Wait a bit - lock should still be held (was extended)
    thread::sleep(Duration::from_millis(60));
    assert!(engine.exists(&key));
}

// ==================== TTL Management Tests ====================

#[test]
fn test_expire_and_ttl() {
    let engine = KvEngine::new();
    let key = KvKey::new("ttl_test").unwrap();

    engine
        .set(&key, KvValue::String("value".to_string()), None)
        .unwrap();
    assert_eq!(engine.ttl(&key), -1); // No TTL

    // Set TTL
    assert_eq!(engine.expire(&key, 60), 1);
    let ttl = engine.ttl(&key);
    assert!(ttl > 55 && ttl <= 60);

    // Non-existent key
    let missing = KvKey::new("missing").unwrap();
    assert_eq!(engine.expire(&missing, 60), 0);
    assert_eq!(engine.ttl(&missing), -2);
}

#[test]
fn test_pexpire_and_pttl() {
    let engine = KvEngine::new();
    let key = KvKey::new("pttl_test").unwrap();

    engine
        .set(&key, KvValue::String("value".to_string()), None)
        .unwrap();
    assert_eq!(engine.pttl(&key), -1);

    // Set TTL in milliseconds
    assert_eq!(engine.pexpire(&key, 5000), 1);
    let pttl = engine.pttl(&key);
    assert!(pttl > 4500 && pttl <= 5000);
}

#[test]
fn test_persist() {
    let engine = KvEngine::new();
    let key = KvKey::new("persist_test").unwrap();

    // Set with TTL
    engine
        .set(
            &key,
            KvValue::String("value".to_string()),
            Some(Duration::from_secs(60)),
        )
        .unwrap();
    assert!(engine.ttl(&key) > 0);

    // Persist removes TTL
    assert_eq!(engine.persist(&key), 1);
    assert_eq!(engine.ttl(&key), -1);

    // Second persist returns 0 (no TTL to remove)
    assert_eq!(engine.persist(&key), 0);
}

#[test]
fn test_getex() {
    let engine = KvEngine::new();
    let key = KvKey::new("getex_test").unwrap();

    engine
        .set(&key, KvValue::String("hello".to_string()), None)
        .unwrap();

    // Get and set TTL
    let value = engine.getex(&key, Some(Duration::from_secs(30)), false);
    assert_eq!(value, Some(KvValue::String("hello".to_string())));
    let ttl = engine.ttl(&key);
    assert!(ttl > 25 && ttl <= 30);

    // Get and persist
    let value = engine.getex(&key, None, true);
    assert_eq!(value, Some(KvValue::String("hello".to_string())));
    assert_eq!(engine.ttl(&key), -1);
}

#[test]
fn test_expire_zero_deletes() {
    let engine = KvEngine::new();
    let key = KvKey::new("expire_zero").unwrap();

    engine
        .set(&key, KvValue::String("value".to_string()), None)
        .unwrap();
    assert!(engine.exists(&key));

    // EXPIRE 0 should delete
    engine.expire(&key, 0);
    assert!(!engine.exists(&key));
}

// ==================== Hash Operations Tests ====================

#[test]
fn test_hset_hget() {
    let engine = KvEngine::new();
    let key = KvKey::new("myhash").unwrap();

    // Set fields
    let added = engine
        .hset(
            &key,
            vec![
                ("field1".to_string(), KvValue::String("value1".to_string())),
                ("field2".to_string(), KvValue::Int(42)),
            ],
        )
        .unwrap();
    assert_eq!(added, 2);

    // Get single field
    assert_eq!(
        engine.hget(&key, "field1").unwrap(),
        Some(KvValue::String("value1".to_string()))
    );
    assert_eq!(engine.hget(&key, "field2").unwrap(), Some(KvValue::Int(42)));
    assert_eq!(engine.hget(&key, "missing").unwrap(), None);

    // Update existing field (should return 0 for added)
    let added = engine
        .hset(
            &key,
            vec![
                ("field1".to_string(), KvValue::String("updated".to_string())),
                ("field3".to_string(), KvValue::String("new".to_string())),
            ],
        )
        .unwrap();
    assert_eq!(added, 1); // Only field3 is new

    assert_eq!(
        engine.hget(&key, "field1").unwrap(),
        Some(KvValue::String("updated".to_string()))
    );
}

#[test]
fn test_hmget_hgetall() {
    let engine = KvEngine::new();
    let key = KvKey::new("myhash2").unwrap();

    engine
        .hset(
            &key,
            vec![
                ("a".to_string(), KvValue::String("1".to_string())),
                ("b".to_string(), KvValue::String("2".to_string())),
                ("c".to_string(), KvValue::String("3".to_string())),
            ],
        )
        .unwrap();

    // HMGET
    let values = engine.hmget(&key, &["a", "c", "missing"]).unwrap();
    assert_eq!(values.len(), 3);
    assert_eq!(values[0], Some(KvValue::String("1".to_string())));
    assert_eq!(values[1], Some(KvValue::String("3".to_string())));
    assert_eq!(values[2], None);

    // HGETALL
    let all = engine.hgetall(&key).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all.get("a"), Some(&KvValue::String("1".to_string())));
}

#[test]
fn test_hdel_hexists_hlen() {
    let engine = KvEngine::new();
    let key = KvKey::new("myhash3").unwrap();

    engine
        .hset(
            &key,
            vec![
                ("f1".to_string(), KvValue::Int(1)),
                ("f2".to_string(), KvValue::Int(2)),
                ("f3".to_string(), KvValue::Int(3)),
            ],
        )
        .unwrap();

    assert_eq!(engine.hlen(&key).unwrap(), 3);
    assert!(engine.hexists(&key, "f1").unwrap());
    assert!(!engine.hexists(&key, "missing").unwrap());

    // Delete fields
    let removed = engine.hdel(&key, &["f1", "f2", "missing"]).unwrap();
    assert_eq!(removed, 2);
    assert_eq!(engine.hlen(&key).unwrap(), 1);
    assert!(!engine.hexists(&key, "f1").unwrap());
}

#[test]
fn test_hash_type_mismatch() {
    let engine = KvEngine::new();
    let key = KvKey::new("string_key").unwrap();

    engine
        .set(&key, KvValue::String("not a hash".to_string()), None)
        .unwrap();

    let result = engine.hset(&key, vec![("f".to_string(), KvValue::Int(1))]);
    assert!(matches!(result, Err(KvError::TypeMismatch { .. })));
}

#[test]
fn test_hincrby() {
    let engine = KvEngine::new();
    let key = KvKey::new("counter_hash").unwrap();

    // HINCRBY on non-existent hash creates it
    let val = engine.hincrby(&key, "count", 5).unwrap();
    assert_eq!(val, 5);

    // HINCRBY increments existing field
    let val = engine.hincrby(&key, "count", 3).unwrap();
    assert_eq!(val, 8);

    // HINCRBY with negative decrement
    let val = engine.hincrby(&key, "count", -2).unwrap();
    assert_eq!(val, 6);

    // HINCRBY on new field
    let val = engine.hincrby(&key, "other", 10).unwrap();
    assert_eq!(val, 10);

    // Verify values stored correctly
    assert_eq!(engine.hget(&key, "count").unwrap(), Some(KvValue::Int(6)));
    assert_eq!(engine.hget(&key, "other").unwrap(), Some(KvValue::Int(10)));
}

#[test]
fn test_hincrby_type_error() {
    let engine = KvEngine::new();
    let key = KvKey::new("mixed_hash").unwrap();

    // Set a string field
    engine
        .hset(
            &key,
            vec![("name".to_string(), KvValue::String("test".to_string()))],
        )
        .unwrap();

    // HINCRBY on string field should fail
    let result = engine.hincrby(&key, "name", 1);
    assert!(matches!(result, Err(KvError::Storage(_))));
}

#[test]
fn test_hincrbyfloat() {
    let engine = KvEngine::new();
    let key = KvKey::new("float_hash").unwrap();

    // HINCRBYFLOAT on non-existent hash creates it
    let val = engine.hincrbyfloat(&key, "score", 1.5).unwrap();
    assert!((val - 1.5).abs() < f64::EPSILON);

    // HINCRBYFLOAT increments existing field
    let val = engine.hincrbyfloat(&key, "score", 2.5).unwrap();
    assert!((val - 4.0).abs() < f64::EPSILON);

    // HINCRBYFLOAT with negative
    let val = engine.hincrbyfloat(&key, "score", -1.0).unwrap();
    assert!((val - 3.0).abs() < f64::EPSILON);
}

#[test]
fn test_hincrbyfloat_from_int() {
    let engine = KvEngine::new();
    let key = KvKey::new("mixed_num_hash").unwrap();

    // Start with integer
    engine.hincrby(&key, "val", 10).unwrap();

    // HINCRBYFLOAT should convert int to float
    let val = engine.hincrbyfloat(&key, "val", 0.5).unwrap();
    assert!((val - 10.5).abs() < f64::EPSILON);

    // Value should now be Float
    let stored = engine.hget(&key, "val").unwrap().unwrap();
    assert!(matches!(stored, KvValue::Float(_)));
}

// ==================== List Operations Tests ====================

#[test]
fn test_lpush_rpush() {
    let engine = KvEngine::new();
    let key = KvKey::new("mylist").unwrap();

    // RPUSH creates list
    let len = engine
        .rpush(
            &key,
            vec![
                KvValue::String("a".to_string()),
                KvValue::String("b".to_string()),
            ],
        )
        .unwrap();
    assert_eq!(len, 2);

    // LPUSH adds to head
    let len = engine
        .lpush(&key, vec![KvValue::String("c".to_string())])
        .unwrap();
    assert_eq!(len, 3);

    // List should be [c, a, b]
    let range = engine.lrange(&key, 0, -1).unwrap();
    assert_eq!(
        range,
        vec![
            KvValue::String("c".to_string()),
            KvValue::String("a".to_string()),
            KvValue::String("b".to_string()),
        ]
    );
}

#[test]
fn test_lpop_rpop() {
    let engine = KvEngine::new();
    let key = KvKey::new("poplist").unwrap();

    engine
        .rpush(
            &key,
            vec![
                KvValue::String("first".to_string()),
                KvValue::String("second".to_string()),
                KvValue::String("third".to_string()),
            ],
        )
        .unwrap();

    // LPOP from head
    assert_eq!(
        engine.lpop(&key),
        Some(KvValue::String("first".to_string()))
    );

    // RPOP from tail
    assert_eq!(
        engine.rpop(&key),
        Some(KvValue::String("third".to_string()))
    );

    // Only "second" remains
    assert_eq!(engine.llen(&key).unwrap(), 1);
    assert_eq!(
        engine.lpop(&key),
        Some(KvValue::String("second".to_string()))
    );

    // Empty now
    assert_eq!(engine.lpop(&key), None);
}

#[test]
fn test_lrange() {
    let engine = KvEngine::new();
    let key = KvKey::new("rangelist").unwrap();

    engine
        .rpush(
            &key,
            vec![
                KvValue::Int(0),
                KvValue::Int(1),
                KvValue::Int(2),
                KvValue::Int(3),
                KvValue::Int(4),
            ],
        )
        .unwrap();

    // Positive indices
    assert_eq!(
        engine.lrange(&key, 0, 2).unwrap(),
        vec![KvValue::Int(0), KvValue::Int(1), KvValue::Int(2)]
    );

    // Negative indices
    assert_eq!(
        engine.lrange(&key, -3, -1).unwrap(),
        vec![KvValue::Int(2), KvValue::Int(3), KvValue::Int(4)]
    );

    // Mixed
    assert_eq!(
        engine.lrange(&key, 1, -2).unwrap(),
        vec![KvValue::Int(1), KvValue::Int(2), KvValue::Int(3)]
    );

    // Out of bounds
    assert_eq!(
        engine.lrange(&key, 0, 100).unwrap(),
        vec![
            KvValue::Int(0),
            KvValue::Int(1),
            KvValue::Int(2),
            KvValue::Int(3),
            KvValue::Int(4)
        ]
    );
}

#[test]
fn test_list_type_mismatch() {
    let engine = KvEngine::new();
    let key = KvKey::new("not_a_list").unwrap();

    engine
        .set(&key, KvValue::String("string".to_string()), None)
        .unwrap();

    let result = engine.rpush(&key, vec![KvValue::Int(1)]);
    assert!(matches!(result, Err(KvError::TypeMismatch { .. })));
}

// ==================== Memory Eviction Tests ====================

#[test]
fn test_maxmemory_config() {
    let engine = KvEngine::new();

    assert_eq!(engine.get_maxmemory(), 0); // Default unlimited
    assert_eq!(engine.get_eviction_policy(), EvictionPolicy::AllKeysLru);

    engine.set_maxmemory(1024 * 1024);
    assert_eq!(engine.get_maxmemory(), 1024 * 1024);

    engine.set_eviction_policy(EvictionPolicy::NoEviction);
    assert_eq!(engine.get_eviction_policy(), EvictionPolicy::NoEviction);
}

#[test]
fn test_eviction_lru() {
    let engine = KvEngine::new();
    engine.set_eviction_policy(EvictionPolicy::AllKeysLru);

    // Set a small memory limit
    engine.set_maxmemory(500);

    // Add first key
    let key1 = KvKey::new("key1").unwrap();
    engine
        .set(&key1, KvValue::String("value1".to_string()), None)
        .unwrap();

    // Sleep to ensure different access times
    thread::sleep(Duration::from_millis(10));

    // Access key1 to make it more recently used
    engine.get(&key1);

    // Add more keys to trigger eviction
    for i in 2..10 {
        let key = KvKey::new(format!("key{}", i)).unwrap();
        let _ = engine.hset(
            &key,
            vec![("f".to_string(), KvValue::String("x".repeat(50)))],
        );
    }

    // Some keys should have been evicted
    let count = engine.len();
    assert!(count < 10, "Expected eviction to occur, got {} keys", count);
}

#[test]
fn test_eviction_noeviction_oom() {
    let engine = KvEngine::new();
    engine.set_eviction_policy(EvictionPolicy::NoEviction);

    // Fill up memory first
    for i in 0..5 {
        let key = KvKey::new(format!("fill{}", i)).unwrap();
        engine
            .set(&key, KvValue::String("x".repeat(100)), None)
            .unwrap();
    }

    // Now set a very small limit (less than current usage)
    let current = engine.estimate_memory();
    engine.set_maxmemory(current / 2);

    // Adding more should fail with OOM
    let key = KvKey::new("new_key").unwrap();
    let result = engine.hset(
        &key,
        vec![("f".to_string(), KvValue::String("x".repeat(200)))],
    );

    assert!(matches!(result, Err(KvError::OutOfMemory)));
}

#[test]
fn test_incremental_memory_accounting_accuracy() {
    let engine = KvEngine::new();
    assert_eq!(engine.estimate_memory(), 0);

    let k1 = KvKey::new("k1").unwrap();
    let k2 = KvKey::new("k2").unwrap();

    engine
        .set(&k1, KvValue::String("hello".repeat(100)), None)
        .unwrap();
    let mem1 = engine.estimate_memory();
    assert!(mem1 > 500);

    // Overwrite with smaller value -> memory must decrease
    engine.set(&k1, KvValue::Int(1), None).unwrap();
    let mem2 = engine.estimate_memory();
    assert!(mem2 < mem1);

    // Add collection and then delete -> memory must return to 0
    engine
        .sadd(&k2, vec!["m1".to_string(), "m2".to_string()])
        .unwrap();
    assert!(engine.estimate_memory() > mem2);

    engine.delete(&k1);
    engine
        .srem(&k2, vec!["m1".to_string(), "m2".to_string()])
        .unwrap();
    assert_eq!(engine.estimate_memory(), 0);
}

#[test]
fn test_tiered_blob_spill_on_write_and_memory_pressure() {
    use crate::persistence::blob_store::BlobStore;
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    let engine = KvEngine::with_shards(16);
    let store = Arc::new(BlobStore::new(temp_dir.path(), 1024, 0).unwrap());
    engine.enable_blob_store(store);

    // 1. Write a 4 KiB payload (>= 1024 spill threshold)
    let big_key = KvKey::new("big_blob").unwrap();
    let payload = vec![7u8; 4096];
    engine
        .set(&big_key, KvValue::Bytes(payload.clone()), None)
        .unwrap();

    assert_eq!(engine.used_disk_bytes(), 4096);
    assert_eq!(engine.spilled_keys(), 1);
    // RAM footprint of the spilled entry should be tiny (< 256 bytes)
    assert!(engine.estimate_memory() < 256);
    assert_eq!(engine.get(&big_key), Some(KvValue::Bytes(payload)));

    // Deleting the key must unlink the blob and drop disk bytes to 0
    assert!(engine.delete(&big_key));
    assert_eq!(engine.used_disk_bytes(), 0);
    assert_eq!(engine.estimate_memory(), 0);

    // 2. Write smaller keys (< 1024) in RAM, then trigger memory-pressure spill-before-evict
    let k1 = KvKey::new("ram_blob_1").unwrap();
    let k2 = KvKey::new("ram_blob_2").unwrap();
    engine
        .set(&k1, KvValue::Bytes(vec![1u8; 512]), None)
        .unwrap();
    assert_eq!(engine.used_disk_bytes(), 0);

    // Set maxmemory below current RAM so next write triggers spill-before-evict on k1
    let ram_used = engine.estimate_memory();
    engine.set_maxmemory(ram_used);

    engine
        .set(&k2, KvValue::Bytes(vec![2u8; 256]), None)
        .unwrap();

    // k1 was spilled to disk rather than deleted, so BOTH k1 and k2 are still readable!
    assert_eq!(engine.used_disk_bytes(), 512);
    assert_eq!(engine.get(&k1), Some(KvValue::Bytes(vec![1u8; 512])));
    assert_eq!(engine.get(&k2), Some(KvValue::Bytes(vec![2u8; 256])));
}

#[test]
fn test_mget_mixed() {
    let engine = KvEngine::new();
    let a = KvKey::new("mget_a").unwrap();
    let b = KvKey::new("mget_b").unwrap();
    let missing = KvKey::new("mget_missing").unwrap();
    engine.set(&a, KvValue::Int(1), None).unwrap();
    engine.set(&b, KvValue::Int(2), None).unwrap();

    assert_eq!(
        engine.mget(&[&a, &b, &missing]),
        vec![Some(KvValue::Int(1)), Some(KvValue::Int(2)), None]
    );
}

#[test]
fn test_mset_with_and_without_ttl() {
    let engine = KvEngine::new();
    let a = KvKey::new("mset_a").unwrap();
    let b = KvKey::new("mset_b").unwrap();
    let c = KvKey::new("mset_c").unwrap();

    engine
        .mset(&[(&a, KvValue::Int(1)), (&b, KvValue::Int(2))], None)
        .unwrap();
    assert_eq!(engine.get(&a), Some(KvValue::Int(1)));
    assert_eq!(engine.ttl(&a), -1);

    engine
        .mset(&[(&c, KvValue::Int(3))], Some(Duration::from_secs(60)))
        .unwrap();
    let ttl = engine.ttl(&c);
    assert!(ttl > 0 && ttl <= 60, "ttl {ttl}");
}

#[test]
fn test_mdel_counts_existing_only() {
    let engine = KvEngine::new();
    let a = KvKey::new("mdel_a").unwrap();
    let b = KvKey::new("mdel_b").unwrap();
    let missing = KvKey::new("mdel_missing").unwrap();
    engine.set(&a, KvValue::Int(1), None).unwrap();
    engine.set(&b, KvValue::Int(2), None).unwrap();

    assert_eq!(engine.mdel(&[&a, &b, &missing]), 2);
    assert!(!engine.exists(&a));
}

#[test]
fn test_mexists_mixed() {
    let engine = KvEngine::new();
    let a = KvKey::new("mexists_a").unwrap();
    let missing = KvKey::new("mexists_missing").unwrap();
    engine.set(&a, KvValue::Int(1), None).unwrap();

    assert_eq!(engine.mexists(&[&a, &missing]), vec![true, false]);
}

#[test]
fn test_expire_positive_and_nonpositive() {
    let engine = KvEngine::new();
    let a = KvKey::new("expire_a").unwrap();
    let missing = KvKey::new("expire_missing").unwrap();
    engine.set(&a, KvValue::Int(1), None).unwrap();

    assert_eq!(engine.expire(&a, 100), 1);
    let ttl = engine.ttl(&a);
    assert!((1..=100).contains(&ttl), "ttl {ttl}");
    assert_eq!(engine.expire(&missing, 100), 0);

    assert_eq!(engine.expire(&a, 0), 1);
    assert!(!engine.exists(&a));
    assert_eq!(engine.expire(&missing, -1), 0);
}

#[test]
fn test_pexpire_nonpositive() {
    let engine = KvEngine::new();
    let a = KvKey::new("pexpire_a").unwrap();
    let missing = KvKey::new("pexpire_missing").unwrap();
    engine.set(&a, KvValue::Int(1), None).unwrap();

    assert_eq!(engine.pexpire(&a, 0), 1);
    assert!(!engine.exists(&a));
    assert_eq!(engine.pexpire(&missing, -5), 0);
    assert_eq!(engine.pexpire(&missing, 5000), 0);
}

#[test]
fn test_ttl_pttl_states() {
    let engine = KvEngine::new();
    let missing = KvKey::new("ttl_missing").unwrap();
    let a = KvKey::new("ttl_a").unwrap();
    let b = KvKey::new("ttl_b").unwrap();

    assert_eq!(engine.ttl(&missing), -2);
    assert_eq!(engine.pttl(&missing), -2);

    engine.set(&a, KvValue::Int(1), None).unwrap();
    assert_eq!(engine.ttl(&a), -1);
    assert_eq!(engine.pttl(&a), -1);

    engine
        .set(&b, KvValue::Int(2), Some(Duration::from_secs(60)))
        .unwrap();
    let pttl = engine.pttl(&b);
    assert!(pttl > 0 && pttl <= 60_000, "pttl {pttl}");
}

#[test]
fn test_persist_missing_key() {
    let engine = KvEngine::new();
    let missing = KvKey::new("persist_missing").unwrap();

    assert_eq!(engine.persist(&missing), 0);
}

#[test]
fn test_getex_plain_read() {
    let engine = KvEngine::new();
    let a = KvKey::new("getex_a").unwrap();
    let missing = KvKey::new("getex_missing").unwrap();
    engine
        .set(&a, KvValue::Int(7), Some(Duration::from_secs(60)))
        .unwrap();

    assert_eq!(engine.getex(&a, None, false), Some(KvValue::Int(7)));
    assert!(engine.ttl(&a) > 0);
    assert_eq!(engine.getex(&missing, None, false), None);
}

#[test]
fn test_engine_set_ops() {
    let engine = KvEngine::new();
    let k = KvKey::new("set_ops").unwrap();

    assert_eq!(
        engine
            .sadd(&k, vec!["a".to_string(), "b".to_string(), "a".to_string()])
            .unwrap(),
        2
    );
    assert_eq!(engine.scard(&k).unwrap(), 2);
    assert!(engine.sismember(&k, "a").unwrap());
    assert!(!engine.sismember(&k, "zz").unwrap());

    let mut members = engine.smembers(&k).unwrap();
    members.sort();
    assert_eq!(members, vec!["a".to_string(), "b".to_string()]);

    assert_eq!(engine.srem(&k, vec!["a".to_string()]).unwrap(), 1);
    assert_eq!(engine.scard(&k).unwrap(), 1);
}

#[test]
fn test_engine_zset_ops() {
    let engine = KvEngine::new();
    let k = KvKey::new("zset_ops").unwrap();

    assert_eq!(
        engine
            .zadd(&k, vec![("a".to_string(), 1.0), ("b".to_string(), 2.0)])
            .unwrap(),
        2
    );
    assert_eq!(engine.zcard(&k).unwrap(), 2);
    assert_eq!(engine.zscore(&k, "b").unwrap(), Some(2.0));
    assert_eq!(engine.zscore(&k, "zz").unwrap(), None);
    assert_eq!(engine.zincrby(&k, "a", 5.0).unwrap(), 6.0);
    assert_eq!(engine.zrank(&k, "b").unwrap(), Some(0));
    assert_eq!(
        engine.zrange(&k, 0, -1).unwrap(),
        vec![("b".to_string(), 2.0), ("a".to_string(), 6.0)]
    );
    assert_eq!(engine.zrem(&k, vec!["b".to_string()]).unwrap(), 1);
    assert_eq!(engine.zcard(&k).unwrap(), 1);
}

#[test]
fn test_engine_hash_numeric_ops() {
    let engine = KvEngine::new();
    let k = KvKey::new("hash_ops").unwrap();

    assert_eq!(engine.hincrby(&k, "n", 5).unwrap(), 5);
    assert_eq!(engine.hincrby(&k, "n", -2).unwrap(), 3);
    assert_eq!(engine.hincrbyfloat(&k, "f", 1.5).unwrap(), 1.5);
    assert!(engine.hexists(&k, "n").unwrap());
    assert!(!engine.hexists(&k, "zz").unwrap());
    assert_eq!(engine.hlen(&k).unwrap(), 2);
    assert_eq!(engine.hdel(&k, &["n"]).unwrap(), 1);
    assert_eq!(engine.hlen(&k).unwrap(), 1);
}

#[test]
fn test_engine_list_pop_empty_and_len() {
    let engine = KvEngine::new();
    let missing = KvKey::new("list_empty_missing").unwrap();

    assert_eq!(engine.lpop(&missing), None);
    assert_eq!(engine.rpop(&missing), None);
    assert_eq!(engine.llen(&missing).unwrap(), 0);
    assert_eq!(engine.lrange(&missing, 0, -1).unwrap(), Vec::new());
}

#[test]
fn test_engine_collection_wrong_type_errors() {
    let engine = KvEngine::new();
    let s = KvKey::new("wrong_type_string").unwrap();
    engine.set(&s, KvValue::Int(1), None).unwrap();

    assert!(matches!(
        engine.hget(&s, "f"),
        Err(KvError::TypeMismatch { .. })
    ));
    assert!(matches!(engine.llen(&s), Err(KvError::TypeMismatch { .. })));
    assert!(matches!(
        engine.lrange(&s, 0, -1),
        Err(KvError::TypeMismatch { .. })
    ));
    assert!(matches!(
        engine.scard(&s),
        Err(KvError::TypeMismatch { .. })
    ));
    assert!(matches!(
        engine.zcard(&s),
        Err(KvError::TypeMismatch { .. })
    ));
    assert!(matches!(
        engine.lpush(&s, vec![KvValue::Int(1)]),
        Err(KvError::TypeMismatch { .. })
    ));
}

#[test]
fn test_list_push_on_expired_key_starts_new_list() {
    let engine = KvEngine::new();
    let k = KvKey::new("list_expired_l").unwrap();
    let r = KvKey::new("list_expired_r").unwrap();
    engine
        .set(&k, KvValue::Int(1), Some(Duration::from_millis(1)))
        .unwrap();
    engine
        .set(&r, KvValue::Int(1), Some(Duration::from_millis(1)))
        .unwrap();
    thread::sleep(Duration::from_millis(20));

    assert_eq!(engine.lpush(&k, vec![KvValue::Int(9)]).unwrap(), 1);
    assert_eq!(engine.llen(&k).unwrap(), 1);

    assert_eq!(engine.rpush(&r, vec![KvValue::Int(9)]).unwrap(), 1);
    assert_eq!(engine.llen(&r).unwrap(), 1);
}

#[test]
fn test_list_lpush_order() {
    let engine = KvEngine::new();
    let k = KvKey::new("list_order").unwrap();

    assert_eq!(
        engine
            .lpush(&k, vec![KvValue::Int(1), KvValue::Int(2)])
            .unwrap(),
        2
    );
    assert_eq!(
        engine.lrange(&k, 0, -1).unwrap(),
        vec![KvValue::Int(2), KvValue::Int(1)]
    );

    assert_eq!(engine.rpush(&k, vec![KvValue::Int(3)]).unwrap(), 3);
    let items = engine.lrange(&k, 0, -1).unwrap();
    assert_eq!(items.last(), Some(&KvValue::Int(3)));
}

#[test]
fn test_list_pop_last_element_removes_key() {
    let engine = KvEngine::new();

    let one_l = KvKey::new("pop_one_l").unwrap();
    engine.rpush(&one_l, vec![KvValue::Int(1)]).unwrap();
    assert_eq!(engine.lpop(&one_l), Some(KvValue::Int(1)));
    assert!(!engine.exists(&one_l));

    let one_r = KvKey::new("pop_one_r").unwrap();
    engine.rpush(&one_r, vec![KvValue::Int(1)]).unwrap();
    assert_eq!(engine.rpop(&one_r), Some(KvValue::Int(1)));
    assert!(!engine.exists(&one_r));

    let two_l = KvKey::new("pop_two_l").unwrap();
    engine
        .rpush(&two_l, vec![KvValue::Int(1), KvValue::Int(2)])
        .unwrap();
    assert_eq!(engine.lpop(&two_l), Some(KvValue::Int(1)));
    assert_eq!(engine.llen(&two_l).unwrap(), 1);

    let two_r = KvKey::new("pop_two_r").unwrap();
    engine
        .rpush(&two_r, vec![KvValue::Int(1), KvValue::Int(2)])
        .unwrap();
    assert_eq!(engine.rpop(&two_r), Some(KvValue::Int(2)));
    assert_eq!(engine.llen(&two_r).unwrap(), 1);
}

#[test]
fn test_list_pop_wrong_type_and_expired() {
    let engine = KvEngine::new();

    let s = KvKey::new("pop_wrong_type").unwrap();
    engine.set(&s, KvValue::Int(1), None).unwrap();
    assert_eq!(engine.lpop(&s), None);
    assert_eq!(engine.rpop(&s), None);

    let k = KvKey::new("pop_expired").unwrap();
    engine
        .set(&k, KvValue::Int(1), Some(Duration::from_millis(1)))
        .unwrap();
    thread::sleep(Duration::from_millis(20));
    assert_eq!(engine.lpop(&k), None);
    assert_eq!(engine.rpop(&k), None);
    assert_eq!(engine.llen(&k).unwrap(), 0);
    assert_eq!(engine.lrange(&k, 0, -1).unwrap(), Vec::new());
}

#[test]
fn test_lrange_bounds() {
    let engine = KvEngine::new();
    let k = KvKey::new("lrange_bounds").unwrap();
    engine
        .rpush(&k, vec![KvValue::Int(1), KvValue::Int(2), KvValue::Int(3)])
        .unwrap();

    assert_eq!(engine.lrange(&k, 5, 10).unwrap(), Vec::new());
    assert_eq!(engine.lrange(&k, 2, 0).unwrap(), Vec::new());
    assert_eq!(
        engine.lrange(&k, -100, 1).unwrap(),
        vec![KvValue::Int(1), KvValue::Int(2)]
    );
    assert_eq!(engine.lrange(&k, 0, -100).unwrap(), Vec::new());
}

#[test]
fn test_lrange_on_empty_list_entry() {
    let engine = KvEngine::new();
    let k = KvKey::new("lrange_empty_entry").unwrap();

    // An empty push on a missing key stores an empty list entry.
    assert_eq!(engine.lpush(&k, Vec::new()).unwrap(), 0);
    assert_eq!(engine.lrange(&k, 0, -1).unwrap(), Vec::new());
}

// ==================== Coverage of engine.rs, engine/entry.rs, engine/eviction.rs ====================

#[test]
fn shard_incr_and_cas_error_paths() {
    use crate::persistence::blob_store::BlobStore;
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    let store = BlobStore::new(temp_dir.path(), 1024, 0).unwrap();
    let shard = Shard::new();

    // incr on a String value is a type mismatch
    shard.set("s".to_string(), KvValue::String("x".to_string()), None);
    assert!(matches!(
        shard.incr("s", 1),
        Err(KvError::TypeMismatch { .. })
    ));

    // incr on a spilled entry is a type mismatch that names the blob
    let blob = store
        .store_value(&KvValue::Bytes(vec![9u8; 2048]))
        .unwrap()
        .unwrap();
    shard.set_entry("spilled".to_string(), Entry::new_spilled(blob, None));
    match shard.incr("spilled", 1) {
        Err(KvError::TypeMismatch { actual, .. }) => assert_eq!(actual, "SpilledBlob"),
        other => panic!("expected TypeMismatch, got {other:?}"),
    }

    // cas on a missing key is KeyNotFound
    assert!(matches!(
        shard.cas("missing", &KvValue::Int(1), KvValue::Int(2), None),
        Err(KvError::KeyNotFound(_))
    ));

    // cas with a wrong expected value changes nothing
    shard.set("n".to_string(), KvValue::Int(5), None);
    assert!(!shard
        .cas("n", &KvValue::Int(4), KvValue::Int(6), None)
        .unwrap());
    assert_eq!(shard.get("n").unwrap().value, KvValue::Int(5));

    // cas with the right value and a TTL sets the expiry
    assert!(shard
        .cas(
            "n",
            &KvValue::Int(5),
            KvValue::Int(6),
            Some(Duration::from_secs(60))
        )
        .unwrap());
    assert_eq!(shard.get("n").unwrap().value, KvValue::Int(6));
    let ttl = shard.ttl("n");
    assert!((1..=60).contains(&ttl), "ttl was {ttl}");

    // cas on a spilled entry compares the value read from disk
    let blob = store
        .store_value(&KvValue::Bytes(vec![3u8; 2048]))
        .unwrap()
        .unwrap();
    shard.set_entry("sp".to_string(), Entry::new_spilled(blob, None));
    assert!(!shard
        .cas(
            "sp",
            &KvValue::Bytes(vec![4u8; 2048]),
            KvValue::Int(1),
            None
        )
        .unwrap());
    assert!(shard
        .cas(
            "sp",
            &KvValue::Bytes(vec![3u8; 2048]),
            KvValue::Int(1),
            None
        )
        .unwrap());
    assert_eq!(shard.get("sp").unwrap().value, KvValue::Int(1));
}

#[test]
fn shard_unlock_and_extend_lock_branches() {
    let shard = Shard::new();

    // a missing key: nothing to release or extend
    assert!(!shard.unlock("nokey", "a").unwrap());
    assert!(!shard
        .extend_lock("nokey", "a", Duration::from_secs(60))
        .unwrap());

    // the lock is held by "a"
    assert!(shard.lock("lk".to_string(), "a".to_string(), Duration::from_secs(60)));
    assert!(matches!(
        shard.unlock("lk", "b"),
        Err(KvError::LockOwnerMismatch { .. })
    ));
    assert!(matches!(
        shard.extend_lock("lk", "b", Duration::from_secs(60)),
        Err(KvError::LockOwnerMismatch { .. })
    ));
    assert!(shard
        .extend_lock("lk", "a", Duration::from_secs(120))
        .unwrap());

    // a key that is not a lock is a type mismatch for both calls
    shard.set("num".to_string(), KvValue::Int(1), None);
    assert!(matches!(
        shard.unlock("num", "a"),
        Err(KvError::TypeMismatch { .. })
    ));
    assert!(matches!(
        shard.extend_lock("num", "a", Duration::from_secs(60)),
        Err(KvError::TypeMismatch { .. })
    ));

    // the owner releases the lock
    assert!(shard.unlock("lk", "a").unwrap());
    assert!(shard.get("lk").is_none());
}

#[test]
fn shard_scan_pttl_persist_getex_branches() {
    let shard = Shard::new();
    shard.set("a:1".to_string(), KvValue::Int(1), None);
    shard.set("a:2".to_string(), KvValue::Int(2), None);
    shard.set("b:1".to_string(), KvValue::Int(3), None);
    shard.set(
        "a:gone".to_string(),
        KvValue::Int(4),
        Some(Duration::from_millis(1)),
    );
    thread::sleep(Duration::from_millis(5));

    // scan skips expired keys and applies the prefix
    let mut keys = shard.scan(Some("a:"), 10);
    keys.sort();
    assert_eq!(keys, vec!["a:1".to_string(), "a:2".to_string()]);
    assert_eq!(shard.scan(None, 10).len(), 3);

    // pttl: -2 for a missing key, -1 for no TTL, positive with a TTL
    assert_eq!(shard.pttl("missing"), -2);
    assert_eq!(shard.pttl("a:1"), -1);
    assert_eq!(shard.expire("a:1", Duration::from_secs(60)), 1);
    let pttl = shard.pttl("a:1");
    assert!(pttl > 0 && pttl <= 60_000, "pttl was {pttl}");

    // persist: 1 when a TTL was removed, 0 otherwise
    assert_eq!(shard.persist("a:1"), 1);
    assert_eq!(shard.persist("a:1"), 0);
    assert_eq!(shard.persist("missing"), 0);
    assert_eq!(shard.pttl("a:1"), -1);

    // getex on the read path (no TTL change)
    assert_eq!(
        shard.getex("a:2", None, false).unwrap().value,
        KvValue::Int(2)
    );
    assert!(shard.getex("missing", None, false).is_none());

    // getex sets a TTL, then removes it
    assert!(shard
        .getex("a:2", Some(Duration::from_secs(60)), false)
        .is_some());
    assert!(shard.pttl("a:2") > 0);
    assert_eq!(
        shard.getex("a:2", None, true).unwrap().value,
        KvValue::Int(2)
    );
    assert_eq!(shard.pttl("a:2"), -1);

    // getex on an expired key returns nothing
    shard.set(
        "tmp".to_string(),
        KvValue::Int(1),
        Some(Duration::from_millis(1)),
    );
    thread::sleep(Duration::from_millis(5));
    assert!(shard.getex("tmp", None, false).is_none());
    assert!(shard
        .getex("tmp", Some(Duration::from_secs(1)), false)
        .is_none());
}

#[test]
fn shard_set_replaces_an_expired_entry() {
    let shard = Shard::new();
    shard.set(
        "k".to_string(),
        KvValue::Int(1),
        Some(Duration::from_millis(1)),
    );
    thread::sleep(Duration::from_millis(5));
    shard.set("k".to_string(), KvValue::Int(2), None);
    assert_eq!(shard.get("k").unwrap().value, KvValue::Int(2));
    assert_eq!(shard.len(), 1);
}

#[test]
fn engine_persistence_accessors_without_persistence() {
    let engine = KvEngine::with_shards(2);
    assert!(!engine.persistence_enabled());
    assert_eq!(engine.fsync_interval_ms(), None);
    assert!(engine.durability_barrier().is_none());
}

#[test]
fn engine_persistence_accessors_with_persistence() {
    use crate::persistence::{PersistenceConfig, PersistenceHandle};
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    let engine = Arc::new(KvEngine::with_shards(2));
    let handle =
        PersistenceHandle::new(PersistenceConfig::new(temp_dir.path()), engine.clone()).unwrap();
    engine.enable_persistence(Arc::new(handle));

    assert!(engine.persistence_enabled());
    assert!(engine.fsync_interval_ms().is_some());

    // a write takes the WAL path, and a barrier is issued for it
    engine
        .set(&KvKey::new("wal").unwrap(), KvValue::Int(1), None)
        .unwrap();
    assert!(engine.durability_barrier().is_some());
}

#[test]
fn setex_and_psetex_set_a_ttl() {
    let engine = KvEngine::with_shards(4);
    let key = KvKey::new("sx").unwrap();
    engine.setex(&key, 60, KvValue::Int(1)).unwrap();
    let ttl = engine.ttl(&key);
    assert!((1..=60).contains(&ttl), "ttl was {ttl}");

    let key2 = KvKey::new("px").unwrap();
    engine.psetex(&key2, 60_000, KvValue::Int(2)).unwrap();
    let pttl = engine.pttl(&key2);
    assert!((1..=60_000).contains(&pttl), "pttl was {pttl}");
}

#[test]
fn engine_len_and_is_empty() {
    let engine = KvEngine::with_shards(4);
    assert_eq!(engine.len(), 0);
    assert!(engine.is_empty());

    engine
        .set(&KvKey::new("one").unwrap(), KvValue::Int(1), None)
        .unwrap();
    assert_eq!(engine.len(), 1);
    assert!(!engine.is_empty());
}

#[test]
fn engine_scan_respects_prefix_and_limit() {
    let engine = KvEngine::with_shards(4);
    for i in 0..5 {
        engine
            .set(
                &KvKey::new(format!("a:{i}")).unwrap(),
                KvValue::Int(i),
                None,
            )
            .unwrap();
    }
    engine
        .set(&KvKey::new("b:0").unwrap(), KvValue::Int(0), None)
        .unwrap();

    assert_eq!(engine.scan(None, 100).len(), 6);
    assert_eq!(engine.scan(Some("a:"), 100).len(), 5);
    assert!(!engine.scan(Some("a:"), 3).is_empty());
    assert!(engine.scan(Some("a:"), 3).len() <= 3);
    assert_eq!(engine.scan(None, 1).len(), 1);
}

#[test]
fn engine_export_import_and_dump_round_trip() {
    use std::collections::HashMap;

    let engine = KvEngine::with_shards(1);
    assert!(engine.export_shard(usize::MAX).is_none());
    assert!(!engine.import_shard(usize::MAX, HashMap::new()));

    engine
        .set(&KvKey::new("k1").unwrap(), KvValue::Int(1), None)
        .unwrap();
    engine
        .set(
            &KvKey::new("k2").unwrap(),
            KvValue::String("v".to_string()),
            Some(Duration::from_secs(60)),
        )
        .unwrap();

    let exported = engine.export_shard(0).unwrap();
    assert_eq!(exported.len(), 2);

    let other = KvEngine::with_shards(1);
    assert!(other.import_shard(0, exported));
    assert_eq!(other.get(&KvKey::new("k1").unwrap()), Some(KvValue::Int(1)));
    assert_eq!(
        other.get(&KvKey::new("k2").unwrap()),
        Some(KvValue::String("v".to_string()))
    );

    // an expired key is in the shard but not in the dumps
    engine
        .set(
            &KvKey::new("gone").unwrap(),
            KvValue::Int(9),
            Some(Duration::from_millis(1)),
        )
        .unwrap();
    thread::sleep(Duration::from_millis(5));
    assert_eq!(engine.dump_values().len(), 2);
    let entries = engine.dump_entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries.iter().filter(|(_, _, ttl)| ttl.is_some()).count(),
        1
    );

    // load_values skips a key that KvKey rejects (the empty key)
    let loaded = KvEngine::with_shards(1);
    loaded.load_values(vec![
        ("k".to_string(), KvValue::Int(1)),
        (String::new(), KvValue::Int(2)),
    ]);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.get(&KvKey::new("k").unwrap()), Some(KvValue::Int(1)));

    // the Default constructors are empty
    assert!(Shard::default().is_empty());
    assert!(KvEngine::default().is_empty());
}

#[test]
fn import_shard_spills_large_values_to_blob_store() {
    use crate::persistence::blob_store::BlobStore;
    use std::collections::HashMap;
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    // one shard, so that every key is read from the shard that imports it
    let engine = KvEngine::with_shards(1);
    engine.enable_blob_store(Arc::new(BlobStore::new(temp_dir.path(), 1024, 0).unwrap()));

    let mut entries = HashMap::new();
    entries.insert(
        "big".to_string(),
        Entry::new(KvValue::Bytes(vec![5u8; 4096]), None),
    );
    entries.insert("small".to_string(), Entry::new(KvValue::Int(7), None));
    assert!(engine.import_shard(0, entries));

    assert_eq!(engine.spilled_keys(), 1);
    assert_eq!(engine.used_disk_bytes(), 4096);
    assert_eq!(
        engine.get(&KvKey::new("big").unwrap()),
        Some(KvValue::Bytes(vec![5u8; 4096]))
    );
    assert_eq!(
        engine.get(&KvKey::new("small").unwrap()),
        Some(KvValue::Int(7))
    );
}

#[test]
fn entry_materialize_value_reads_a_spilled_blob() {
    use crate::persistence::blob_store::BlobStore;
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    let store = BlobStore::new(temp_dir.path(), 1024, 0).unwrap();
    let payload = vec![8u8; 2048];
    let blob = store
        .store_value(&KvValue::Bytes(payload.clone()))
        .unwrap()
        .unwrap();

    let spilled = Entry::new_spilled(blob, None);
    assert_eq!(spilled.materialize_value(), Some(KvValue::Bytes(payload)));
    let inline = Entry::new(KvValue::Int(5), None);
    assert_eq!(inline.materialize_value(), Some(KvValue::Int(5)));
}

#[test]
fn estimate_value_size_covers_every_variant() {
    use std::collections::{BTreeMap, HashSet};

    assert_eq!(Shard::estimate_value_size(&KvValue::Int(1)), 8);
    assert_eq!(Shard::estimate_value_size(&KvValue::Float(1.5)), 8);
    assert_eq!(
        Shard::estimate_value_size(&KvValue::Decimal(Decimal::ONE)),
        16
    );
    assert_eq!(
        Shard::estimate_value_size(&KvValue::String("abc".to_string())),
        27
    );
    assert_eq!(
        Shard::estimate_value_size(&KvValue::Bytes(vec![0u8; 10])),
        34
    );
    assert_eq!(
        Shard::estimate_value_size(&KvValue::List(vec![KvValue::Int(1), KvValue::Int(2)])),
        40
    );

    let mut map = HashMap::new();
    map.insert("ab".to_string(), KvValue::Int(1));
    assert_eq!(Shard::estimate_value_size(&KvValue::Map(map)), 58);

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
    let shard = Shard::new();
    // "d" is the oldest key, and it has already expired
    shard.set(
        "d".to_string(),
        KvValue::Int(0),
        Some(Duration::from_millis(1)),
    );
    thread::sleep(Duration::from_millis(5));
    // "a" is read three times, so it is used often but was used before b and c
    shard.set("a".to_string(), KvValue::Int(1), None);
    for _ in 0..3 {
        shard.get("a");
    }
    shard.set("b".to_string(), KvValue::Int(2), None);
    shard.set(
        "c".to_string(),
        KvValue::Int(3),
        Some(Duration::from_secs(60)),
    );

    assert_eq!(shard.get_lru_key(false).as_deref(), Some("a"));
    assert_eq!(shard.get_lfu_key(false).as_deref(), Some("b"));
    assert_eq!(shard.get_lru_key(true).as_deref(), Some("c"));
    assert_eq!(shard.get_lfu_key(true).as_deref(), Some("c"));

    assert!(Shard::new().get_lru_key(false).is_none());
    assert!(Shard::new().get_lfu_key(true).is_none());

    // a String or Bytes payload of at least 128 bytes can be spilled
    let big = Shard::new();
    big.set("s".to_string(), KvValue::String("x".repeat(128)), None);
    assert!(
        big.sample_eviction_candidate(false, false, 8)
            .unwrap()
            .can_spill
    );

    let small = Shard::new();
    small.set("s".to_string(), KvValue::String("x".repeat(127)), None);
    assert!(
        !small
            .sample_eviction_candidate(false, false, 8)
            .unwrap()
            .can_spill
    );

    let bytes = Shard::new();
    bytes.set("b".to_string(), KvValue::Bytes(vec![0u8; 200]), None);
    assert!(
        bytes
            .sample_eviction_candidate(false, true, 8)
            .unwrap()
            .can_spill
    );
}

#[test]
fn try_spill_key_covers_each_refusal() {
    use crate::persistence::blob_store::BlobStore;
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    let store = BlobStore::new(temp_dir.path(), 1024, 0).unwrap();
    let shard = Shard::new();
    shard.set("big".to_string(), KvValue::Bytes(vec![1u8; 2048]), None);
    shard.set("num".to_string(), KvValue::Int(1), None);
    shard.set(
        "gone".to_string(),
        KvValue::Bytes(vec![2u8; 2048]),
        Some(Duration::from_millis(1)),
    );
    thread::sleep(Duration::from_millis(5));

    assert!(!shard.try_spill_key("missing", &store));
    assert!(!shard.try_spill_key("num", &store));
    assert!(!shard.try_spill_key("gone", &store));

    assert!(shard.try_spill_key("big", &store));
    assert_eq!(store.used_disk_bytes(), 2048);
    assert!(!shard.try_spill_key("big", &store));
    assert_eq!(
        shard.get("big").unwrap().value,
        KvValue::Bytes(vec![1u8; 2048])
    );

    // the disk quota is full: store_value refuses the payload
    let quota_dir = TempDir::new().unwrap();
    let tight = BlobStore::new(quota_dir.path(), 1024, 16).unwrap();
    let quota_shard = Shard::new();
    quota_shard.set("q".to_string(), KvValue::Bytes(vec![3u8; 2048]), None);
    assert!(!quota_shard.try_spill_key("q", &tight));

    // the blob directory is gone: store_value fails with an I/O error
    let io_dir = TempDir::new().unwrap();
    let broken = BlobStore::new(io_dir.path(), 1024, 0).unwrap();
    std::fs::remove_dir_all(io_dir.path().join("blobs")).unwrap();
    assert!(!quota_shard.try_spill_key("q", &broken));
}

#[test]
fn set_falls_back_to_ram_when_blob_write_fails() {
    use crate::persistence::blob_store::BlobStore;
    use tempfile::TempDir;

    let temp_dir = TempDir::new().unwrap();
    let engine = KvEngine::with_shards(1);
    engine.enable_blob_store(Arc::new(BlobStore::new(temp_dir.path(), 1024, 0).unwrap()));
    std::fs::remove_dir_all(temp_dir.path().join("blobs")).unwrap();

    let key = KvKey::new("ram").unwrap();
    engine
        .set(&key, KvValue::Bytes(vec![4u8; 4096]), None)
        .unwrap();
    assert_eq!(engine.spilled_keys(), 0);
    assert_eq!(engine.get(&key), Some(KvValue::Bytes(vec![4u8; 4096])));
}

#[test]
fn eviction_policy_names_round_trip() {
    assert_eq!(
        EvictionPolicy::from_str_name(" LRU "),
        Some(EvictionPolicy::AllKeysLru)
    );
    assert_eq!(
        EvictionPolicy::from_str_name("allkeys-lru"),
        Some(EvictionPolicy::AllKeysLru)
    );
    assert_eq!(
        EvictionPolicy::from_str_name("volatile-lru"),
        Some(EvictionPolicy::VolatileLru)
    );
    assert_eq!(
        EvictionPolicy::from_str_name("lfu"),
        Some(EvictionPolicy::AllKeysLfu)
    );
    assert_eq!(
        EvictionPolicy::from_str_name("allkeys-lfu"),
        Some(EvictionPolicy::AllKeysLfu)
    );
    assert_eq!(
        EvictionPolicy::from_str_name("none"),
        Some(EvictionPolicy::NoEviction)
    );
    assert_eq!(
        EvictionPolicy::from_str_name("noeviction"),
        Some(EvictionPolicy::NoEviction)
    );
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
fn eviction_loop_frees_one_key_for_each_policy() {
    // 200 keys in 32 shards: the sampler probes more than 16 non-empty shards
    for policy in [
        EvictionPolicy::AllKeysLru,
        EvictionPolicy::AllKeysLfu,
        EvictionPolicy::VolatileLru,
    ] {
        let engine = KvEngine::with_shards(32);
        for i in 0..200 {
            engine
                .set(
                    &KvKey::new(format!("k{i}")).unwrap(),
                    KvValue::Int(i),
                    Some(Duration::from_secs(600)),
                )
                .unwrap();
        }
        let before = engine.estimate_memory();
        engine.set_eviction_policy(policy);
        engine.set_maxmemory(before);

        engine
            .set(&KvKey::new("new").unwrap(), KvValue::Int(0), None)
            .unwrap();
        assert_eq!(engine.evicted_keys(), 1, "policy {}", policy.as_str());
    }
}

#[test]
fn eviction_reports_out_of_memory_when_nothing_is_evictable() {
    // only an expired key: it uses memory, but it is no candidate
    let engine = KvEngine::with_shards(1);
    engine
        .set(
            &KvKey::new("old").unwrap(),
            KvValue::Int(1),
            Some(Duration::from_millis(1)),
        )
        .unwrap();
    thread::sleep(Duration::from_millis(5));
    engine.set_maxmemory(1);
    engine.set_eviction_policy(EvictionPolicy::AllKeysLru);
    assert!(matches!(
        engine.set(&KvKey::new("new").unwrap(), KvValue::Int(2), None),
        Err(KvError::OutOfMemory)
    ));

    // only keys without a TTL, under volatile-lru
    let engine = KvEngine::with_shards(1);
    engine
        .set(&KvKey::new("plain").unwrap(), KvValue::Int(1), None)
        .unwrap();
    engine.set_maxmemory(1);
    engine.set_eviction_policy(EvictionPolicy::VolatileLru);
    assert!(matches!(
        engine.set(&KvKey::new("new").unwrap(), KvValue::Int(2), None),
        Err(KvError::OutOfMemory)
    ));
    assert_eq!(engine.evicted_keys(), 0);
}

#[test]
fn eviction_gives_up_after_sixteen_rounds() {
    let engine = KvEngine::with_shards(1);
    for i in 0..40 {
        engine
            .set(&KvKey::new(format!("g{i}")).unwrap(), KvValue::Int(i), None)
            .unwrap();
    }
    engine.set_maxmemory(1);
    engine.set_eviction_policy(EvictionPolicy::AllKeysLru);

    assert!(matches!(
        engine.set(&KvKey::new("new").unwrap(), KvValue::Int(0), None),
        Err(KvError::OutOfMemory)
    ));
    assert_eq!(engine.evicted_keys(), 16);
}

#[test]
fn eviction_evicts_a_big_value_when_no_blob_store_is_set() {
    // a 200-byte String is a spill candidate, but no blob store is set: it is evicted
    let engine = KvEngine::with_shards(1);
    engine
        .set(
            &KvKey::new("big").unwrap(),
            KvValue::String("x".repeat(200)),
            None,
        )
        .unwrap();
    engine.set_maxmemory(engine.estimate_memory());

    engine
        .set(&KvKey::new("new").unwrap(), KvValue::Int(1), None)
        .unwrap();
    assert_eq!(engine.evicted_keys(), 1);
    assert_eq!(engine.spilled_keys(), 0);
    assert!(!engine.exists(&KvKey::new("big").unwrap()));
}

#[test]
fn used_disk_bytes_is_zero_without_blob_store() {
    let engine = KvEngine::with_shards(1);
    assert_eq!(engine.used_disk_bytes(), 0);
    assert_eq!(engine.evicted_keys(), 0);
    assert_eq!(engine.spilled_keys(), 0);
}
