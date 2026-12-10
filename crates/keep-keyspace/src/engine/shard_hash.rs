use super::{Entry, Shard};
use crate::error::KvError;
use crate::types::KvValue;

impl Shard {
    // ==================== Hash Operations ====================

    /// Set fields in a hash (HSET/HMSET)
    /// Returns number of new fields added (not updated)
    pub fn hset(&self, key: &str, fields: Vec<(String, KvValue)>) -> Result<usize, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::Map(map) => {
                        let mut added = 0;
                        for (field, value) in fields {
                            if !map.contains_key(&field) {
                                added += 1;
                            }
                            map.insert(field, value);
                        }
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(added)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => {
                let mut map = std::collections::HashMap::new();
                let count = fields.len();
                for (field, value) in fields {
                    map.insert(field, value);
                }
                self.insert_entry(
                    &mut guard,
                    key.to_string(),
                    Entry::new(KvValue::Map(map), None),
                );
                Ok(count)
            }
        }
    }

    /// Get a field from a hash (HGET)
    pub fn hget(&self, key: &str, field: &str) -> Result<Option<KvValue>, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::Map(map) => Ok(map.get(field).cloned()),
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(None),
        }
    }

    /// Get multiple fields from a hash (HMGET)
    pub fn hmget(&self, key: &str, fields: &[&str]) -> Result<Vec<Option<KvValue>>, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::Map(map) => Ok(fields.iter().map(|f| map.get(*f).cloned()).collect()),
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(fields.iter().map(|_| None).collect()),
        }
    }

    /// Get all fields and values from a hash (HGETALL)
    pub fn hgetall(
        &self,
        key: &str,
    ) -> Result<std::collections::HashMap<String, KvValue>, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::Map(map) => Ok(map.clone()),
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(std::collections::HashMap::new()),
        }
    }

    /// Delete fields from a hash (HDEL)
    pub fn hdel(&self, key: &str, fields: &[&str]) -> Result<usize, KvError> {
        let mut guard = self.data.write();
        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::Map(map) => {
                        let mut removed = 0;
                        for field in fields {
                            if map.remove(*field).is_some() {
                                removed += 1;
                            }
                        }
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(removed)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(0),
        }
    }

    /// Check if a field exists in a hash (HEXISTS)
    pub fn hexists(&self, key: &str, field: &str) -> Result<bool, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => match &entry.value {
                KvValue::Map(map) => Ok(map.contains_key(field)),
                other => Err(KvError::TypeMismatch {
                    expected: "Map".to_string(),
                    actual: format!("{:?}", std::mem::discriminant(other)),
                }),
            },
            _ => Ok(false),
        }
    }

    /// Get number of fields in a hash (HLEN)
    pub fn hlen(&self, key: &str) -> Result<usize, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => match &entry.value {
                KvValue::Map(map) => Ok(map.len()),
                other => Err(KvError::TypeMismatch {
                    expected: "Map".to_string(),
                    actual: format!("{:?}", std::mem::discriminant(other)),
                }),
            },
            _ => Ok(0),
        }
    }

    /// Increment integer value of a hash field (HINCRBY)
    pub fn hincrby(&self, key: &str, field: &str, increment: i64) -> Result<i64, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::Map(map) => {
                        let new_val = match map.get(field) {
                            Some(KvValue::Int(n)) => n.checked_add(increment).ok_or_else(|| {
                                KvError::Storage("increment would overflow".to_string())
                            })?,
                            Some(_) => {
                                return Err(KvError::Storage(
                                    "hash value is not an integer".to_string(),
                                ));
                            }
                            None => increment,
                        };
                        map.insert(field.to_string(), KvValue::Int(new_val));
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(new_val)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => {
                let mut map = std::collections::HashMap::new();
                map.insert(field.to_string(), KvValue::Int(increment));
                self.insert_entry(
                    &mut guard,
                    key.to_string(),
                    Entry::new(KvValue::Map(map), None),
                );
                Ok(increment)
            }
        }
    }

    /// Increment float value of a hash field (HINCRBYFLOAT)
    pub fn hincrbyfloat(&self, key: &str, field: &str, increment: f64) -> Result<f64, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::Map(map) => {
                        let current = match map.get(field) {
                            Some(KvValue::Float(f)) => *f,
                            Some(KvValue::Int(n)) => *n as f64,
                            Some(_) => {
                                return Err(KvError::Storage(
                                    "hash value is not a number".to_string(),
                                ));
                            }
                            None => 0.0,
                        };
                        let new_val = current + increment;
                        if new_val.is_nan() || new_val.is_infinite() {
                            return Err(KvError::Storage(
                                "increment would produce infinity or NaN".to_string(),
                            ));
                        }
                        map.insert(field.to_string(), KvValue::Float(new_val));
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(new_val)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "Map".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => {
                let mut map = std::collections::HashMap::new();
                map.insert(field.to_string(), KvValue::Float(increment));
                self.insert_entry(
                    &mut guard,
                    key.to_string(),
                    Entry::new(KvValue::Map(map), None),
                );
                Ok(increment)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Duration;

    /// Set a key that is already expired (1 ms TTL, then wait).
    fn set_expired(shard: &Shard, key: &str) {
        shard.set_entry(
            key.to_string(),
            Entry::new(KvValue::Int(1), Some(Duration::from_millis(1))),
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    /// Set a key that holds an Int (wrong type for hash ops).
    fn set_wrong_type(shard: &Shard, key: &str) {
        shard.set_entry(key.to_string(), Entry::new(KvValue::Int(1), None));
    }

    #[test]
    fn hash_ops_on_wrong_type_return_type_mismatch() {
        let shard = Shard::new();
        set_wrong_type(&shard, "s");
        assert!(matches!(
            shard.hset("s", vec![("f".to_string(), KvValue::Int(1))]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.hget("s", "f"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.hmget("s", &["f"]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.hgetall("s"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.hdel("s", &["f"]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.hexists("s", "f"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(shard.hlen("s"), Err(KvError::TypeMismatch { .. })));
        assert!(matches!(
            shard.hincrby("s", "f", 1),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.hincrbyfloat("s", "f", 1.0),
            Err(KvError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn hash_ops_on_missing_or_expired_key() {
        let shard = Shard::new();
        set_expired(&shard, "e");
        for k in ["m", "e"] {
            assert_eq!(shard.hget(k, "f").unwrap(), None);
            assert_eq!(shard.hmget(k, &["a", "b"]).unwrap(), vec![None, None]);
            assert_eq!(shard.hgetall(k).unwrap(), HashMap::new());
            assert_eq!(shard.hdel(k, &["f"]).unwrap(), 0);
            assert!(!shard.hexists(k, "f").unwrap());
            assert_eq!(shard.hlen(k).unwrap(), 0);
        }
    }

    #[test]
    fn hset_on_expired_key_creates_new_hash() {
        let shard = Shard::new();
        set_expired(&shard, "e");
        assert_eq!(
            shard
                .hset("e", vec![("f".to_string(), KvValue::Int(1))])
                .unwrap(),
            1
        );
        assert_eq!(shard.hget("e", "f").unwrap(), Some(KvValue::Int(1)));
    }

    #[test]
    fn hincrby_on_expired_key_creates_new_hash() {
        let shard = Shard::new();
        set_expired(&shard, "e");
        assert_eq!(shard.hincrby("e", "n", 4).unwrap(), 4);
    }

    #[test]
    fn hincrbyfloat_on_expired_key_creates_new_hash() {
        let shard = Shard::new();
        set_expired(&shard, "e");
        assert_eq!(shard.hincrbyfloat("e", "x", 1.5).unwrap(), 1.5);
    }

    #[test]
    fn hincrby_overflow_returns_storage_error() {
        let shard = Shard::new();
        assert_eq!(shard.hincrby("k", "n", i64::MAX).unwrap(), i64::MAX);
        assert!(matches!(
            shard.hincrby("k", "n", 1),
            Err(KvError::Storage(_))
        ));
        assert_eq!(shard.hget("k", "n").unwrap(), Some(KvValue::Int(i64::MAX)));
    }

    #[test]
    fn hincrby_on_non_integer_field_returns_storage_error() {
        let shard = Shard::new();
        shard
            .hset(
                "k",
                vec![("s".to_string(), KvValue::String("x".to_string()))],
            )
            .unwrap();
        assert!(matches!(
            shard.hincrby("k", "s", 1),
            Err(KvError::Storage(_))
        ));
    }

    #[test]
    fn hincrbyfloat_on_non_number_field_returns_storage_error() {
        let shard = Shard::new();
        shard
            .hset(
                "k",
                vec![("s".to_string(), KvValue::String("x".to_string()))],
            )
            .unwrap();
        assert!(matches!(
            shard.hincrbyfloat("k", "s", 1.0),
            Err(KvError::Storage(_))
        ));
    }

    #[test]
    fn hincrbyfloat_nan_or_infinity_returns_storage_error() {
        let shard = Shard::new();
        assert_eq!(shard.hincrbyfloat("k", "x", 1.0).unwrap(), 1.0);
        assert!(matches!(
            shard.hincrbyfloat("k", "x", f64::INFINITY),
            Err(KvError::Storage(_))
        ));
        assert!(matches!(
            shard.hincrbyfloat("k", "x", f64::NAN),
            Err(KvError::Storage(_))
        ));
    }

    #[test]
    fn hincrbyfloat_on_missing_field_of_existing_hash() {
        let shard = Shard::new();
        shard
            .hset("k", vec![("a".to_string(), KvValue::Int(1))])
            .unwrap();
        assert_eq!(shard.hincrbyfloat("k", "x", 1.5).unwrap(), 1.5);
        assert_eq!(shard.hget("k", "a").unwrap(), Some(KvValue::Int(1)));
    }

    #[test]
    fn hset_existing_field_counts_only_new_fields() {
        let shard = Shard::new();
        assert_eq!(
            shard
                .hset("k", vec![("a".to_string(), KvValue::Int(1))])
                .unwrap(),
            1
        );
        assert_eq!(
            shard
                .hset(
                    "k",
                    vec![
                        ("a".to_string(), KvValue::Int(2)),
                        ("b".to_string(), KvValue::Int(3)),
                    ],
                )
                .unwrap(),
            1
        );
        assert_eq!(shard.hget("k", "a").unwrap(), Some(KvValue::Int(2)));
    }
}
