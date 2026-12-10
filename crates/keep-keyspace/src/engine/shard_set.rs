use super::{Entry, Shard};
use crate::error::KvError;
use crate::types::KvValue;

impl Shard {
    // ==================== Set Operations ====================

    /// Add members to a set (SADD)
    pub fn sadd(&self, key: &str, members: Vec<String>) -> Result<usize, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::Set(set) => {
                        let mut added = 0;
                        for member in members {
                            if set.insert(member) {
                                added += 1;
                            }
                        }
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(added)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "Set".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => {
                let mut set = std::collections::HashSet::new();
                let mut added = 0;
                for member in members {
                    if set.insert(member) {
                        added += 1;
                    }
                }
                self.insert_entry(
                    &mut guard,
                    key.to_string(),
                    Entry::new(KvValue::Set(set), None),
                );
                Ok(added)
            }
        }
    }

    /// Remove members from a set (SREM)
    pub fn srem(&self, key: &str, members: Vec<String>) -> Result<usize, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::Set(set) => {
                        let mut removed = 0;
                        for member in members {
                            if set.remove(&member) {
                                removed += 1;
                            }
                        }
                        if set.is_empty() {
                            self.remove_entry(&mut guard, key);
                        } else {
                            self.refresh_entry_ram(key.len(), entry);
                        }
                        Ok(removed)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "Set".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(0),
        }
    }

    /// Get all members of a set (SMEMBERS)
    pub fn smembers(&self, key: &str) -> Result<Vec<String>, KvError> {
        let guard = self.data.read();

        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::Set(set) => Ok(set.iter().cloned().collect()),
                    other => Err(KvError::TypeMismatch {
                        expected: "Set".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Check if member exists in set (SISMEMBER)
    pub fn sismember(&self, key: &str, member: &str) -> Result<bool, KvError> {
        let guard = self.data.read();

        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::Set(set) => Ok(set.contains(member)),
                    other => Err(KvError::TypeMismatch {
                        expected: "Set".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(false),
        }
    }

    /// Get cardinality (size) of set (SCARD)
    pub fn scard(&self, key: &str) -> Result<usize, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => match &entry.value {
                KvValue::Set(set) => Ok(set.len()),
                other => Err(KvError::TypeMismatch {
                    expected: "Set".to_string(),
                    actual: format!("{:?}", std::mem::discriminant(other)),
                }),
            },
            _ => Ok(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Set a key that is already expired (1 ms TTL, then wait).
    fn set_expired(shard: &Shard, key: &str) {
        shard.set_entry(
            key.to_string(),
            Entry::new(KvValue::Int(1), Some(Duration::from_millis(1))),
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    /// Set a key that holds an Int (wrong type for set ops).
    fn set_wrong_type(shard: &Shard, key: &str) {
        shard.set_entry(key.to_string(), Entry::new(KvValue::Int(1), None));
    }

    #[test]
    fn set_ops_on_wrong_type_return_type_mismatch() {
        let shard = Shard::new();
        set_wrong_type(&shard, "s");
        assert!(matches!(
            shard.sadd("s", vec!["a".to_string()]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.srem("s", vec!["a".to_string()]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.smembers("s"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.sismember("s", "a"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.scard("s"),
            Err(KvError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn set_ops_on_missing_or_expired_key() {
        let shard = Shard::new();
        set_expired(&shard, "e");
        for k in ["m", "e"] {
            assert_eq!(shard.srem(k, vec!["a".to_string()]).unwrap(), 0);
            assert_eq!(shard.smembers(k).unwrap(), Vec::<String>::new());
            assert!(!shard.sismember(k, "a").unwrap());
            assert_eq!(shard.scard(k).unwrap(), 0);
        }
    }

    #[test]
    fn sadd_creates_set_and_counts_new_members_only() {
        let shard = Shard::new();
        assert_eq!(
            shard
                .sadd("k", vec!["a".to_string(), "b".to_string(), "a".to_string()],)
                .unwrap(),
            2
        );
        assert_eq!(
            shard
                .sadd("k", vec!["b".to_string(), "c".to_string()])
                .unwrap(),
            1
        );
        assert_eq!(shard.scard("k").unwrap(), 3);
        assert!(shard.sismember("k", "c").unwrap());
        assert!(!shard.sismember("k", "zz").unwrap());
    }

    #[test]
    fn sadd_on_expired_key_creates_new_set() {
        let shard = Shard::new();
        set_expired(&shard, "e");
        assert_eq!(shard.sadd("e", vec!["a".to_string()]).unwrap(), 1);
        assert_eq!(shard.scard("e").unwrap(), 1);
    }

    #[test]
    fn smembers_returns_all_members() {
        let shard = Shard::new();
        shard
            .sadd("k", vec!["x".to_string(), "y".to_string()])
            .unwrap();
        let mut members = shard.smembers("k").unwrap();
        members.sort();
        assert_eq!(members, vec!["x".to_string(), "y".to_string()]);
    }

    #[test]
    fn srem_removes_members_and_deletes_empty_set() {
        let shard = Shard::new();
        shard
            .sadd("k", vec!["a".to_string(), "b".to_string()])
            .unwrap();
        assert_eq!(
            shard
                .srem("k", vec!["a".to_string(), "zz".to_string()])
                .unwrap(),
            1
        );
        assert_eq!(shard.scard("k").unwrap(), 1);
        assert_eq!(shard.srem("k", vec!["b".to_string()]).unwrap(), 1);
        assert_eq!(shard.scard("k").unwrap(), 0);
        assert_eq!(shard.ttl("k"), -2);
    }
}
