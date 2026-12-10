use super::{Entry, Shard};
use crate::error::KvError;
use crate::types::KvValue;

impl Shard {
    // ==================== Sorted Set Operations ====================

    /// Add members with scores to sorted set (ZADD)
    pub fn zadd(&self, key: &str, members: Vec<(String, f64)>) -> Result<usize, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::SortedSet(ss) => {
                        let mut added = 0;
                        for (member, score) in members {
                            if !ss.contains_key(&member) {
                                added += 1;
                            }
                            ss.insert(member, score);
                        }
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(added)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "SortedSet".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => {
                let mut ss = std::collections::BTreeMap::new();
                let mut added = 0;
                for (member, score) in members {
                    if !ss.contains_key(&member) {
                        added += 1;
                    }
                    ss.insert(member, score);
                }
                self.insert_entry(
                    &mut guard,
                    key.to_string(),
                    Entry::new(KvValue::SortedSet(ss), None),
                );
                Ok(added)
            }
        }
    }

    /// Remove members from sorted set (ZREM)
    pub fn zrem(&self, key: &str, members: Vec<String>) -> Result<usize, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::SortedSet(ss) => {
                        let mut removed = 0;
                        for member in members {
                            if ss.remove(&member).is_some() {
                                removed += 1;
                            }
                        }
                        if ss.is_empty() {
                            self.remove_entry(&mut guard, key);
                        } else {
                            self.refresh_entry_ram(key.len(), entry);
                        }
                        Ok(removed)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "SortedSet".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(0),
        }
    }

    /// Get score of member (ZSCORE)
    pub fn zscore(&self, key: &str, member: &str) -> Result<Option<f64>, KvError> {
        let guard = self.data.read();

        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::SortedSet(ss) => Ok(ss.get(member).copied()),
                    other => Err(KvError::TypeMismatch {
                        expected: "SortedSet".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(None),
        }
    }

    /// Increment score of member (ZINCRBY)
    pub fn zincrby(&self, key: &str, member: &str, increment: f64) -> Result<f64, KvError> {
        let mut guard = self.data.write();

        match guard.get_mut(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &mut entry.value {
                    KvValue::SortedSet(ss) => {
                        let new_score = ss.get(member).unwrap_or(&0.0) + increment;
                        ss.insert(member.to_string(), new_score);
                        entry.version += 1;
                        self.refresh_entry_ram(key.len(), entry);
                        Ok(new_score)
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "SortedSet".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => {
                let mut ss = std::collections::BTreeMap::new();
                ss.insert(member.to_string(), increment);
                self.insert_entry(
                    &mut guard,
                    key.to_string(),
                    Entry::new(KvValue::SortedSet(ss), None),
                );
                Ok(increment)
            }
        }
    }

    /// Get rank of member (0-based, ascending by score) (ZRANK)
    pub fn zrank(&self, key: &str, member: &str) -> Result<Option<usize>, KvError> {
        let guard = self.data.read();

        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::SortedSet(ss) => {
                        let mut items: Vec<_> = ss.iter().collect();
                        items.sort_by(|a, b| {
                            a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal)
                        });
                        Ok(items.iter().position(|(m, _)| *m == member))
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "SortedSet".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(None),
        }
    }

    /// Get range by rank (ZRANGE)
    pub fn zrange(&self, key: &str, start: i64, stop: i64) -> Result<Vec<(String, f64)>, KvError> {
        let guard = self.data.read();

        match guard.get(key) {
            Some(entry) if !entry.is_expired() => {
                entry.touch();
                match &entry.value {
                    KvValue::SortedSet(ss) => {
                        let mut items: Vec<_> = ss.iter().map(|(m, s)| (m.clone(), *s)).collect();
                        items.sort_by(|a, b| {
                            a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
                        });

                        let len = items.len() as i64;
                        let start_idx = if start < 0 {
                            (len + start).max(0)
                        } else {
                            start.min(len)
                        } as usize;
                        let stop_idx = if stop < 0 {
                            (len + stop + 1).max(0)
                        } else {
                            (stop + 1).min(len)
                        } as usize;

                        if start_idx >= stop_idx {
                            return Ok(Vec::new());
                        }

                        Ok(items[start_idx..stop_idx].to_vec())
                    }
                    other => Err(KvError::TypeMismatch {
                        expected: "SortedSet".to_string(),
                        actual: format!("{:?}", std::mem::discriminant(other)),
                    }),
                }
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Get cardinality of sorted set (ZCARD)
    pub fn zcard(&self, key: &str) -> Result<usize, KvError> {
        let guard = self.data.read();
        match guard.get(key) {
            Some(entry) if !entry.is_expired() => match &entry.value {
                KvValue::SortedSet(ss) => Ok(ss.len()),
                other => Err(KvError::TypeMismatch {
                    expected: "SortedSet".to_string(),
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

    /// A shard whose key "s" holds an Int, not a sorted set
    fn wrong_type_shard() -> Shard {
        let shard = Shard::new();
        shard.set_entry("s".to_string(), Entry::new(KvValue::Int(1), None));
        shard
    }

    /// A shard whose key "e" holds a sorted set that has already expired
    fn expired_key_shard() -> Shard {
        let shard = Shard::new();
        shard.set_entry(
            "e".to_string(),
            Entry::new(KvValue::Int(1), Some(Duration::from_millis(1))),
        );
        std::thread::sleep(Duration::from_millis(20));
        shard
    }

    /// A shard whose key "k" holds lo (1.0), mid (5.0) and hi (9.0)
    fn ranked_shard() -> Shard {
        let shard = Shard::new();
        shard
            .zadd(
                "k",
                vec![
                    ("hi".to_string(), 9.0),
                    ("lo".to_string(), 1.0),
                    ("mid".to_string(), 5.0),
                ],
            )
            .unwrap();
        shard
    }

    #[test]
    fn zset_ops_on_wrong_type_return_type_mismatch() {
        let shard = wrong_type_shard();
        assert!(matches!(
            shard.zadd("s", vec![("a".to_string(), 1.0)]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.zrem("s", vec!["a".to_string()]),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.zscore("s", "a"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.zincrby("s", "a", 1.0),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.zrank("s", "a"),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.zrange("s", 0, -1),
            Err(KvError::TypeMismatch { .. })
        ));
        assert!(matches!(
            shard.zcard("s"),
            Err(KvError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn zset_ops_on_missing_or_expired_key() {
        let shard = expired_key_shard();
        for key in ["k", "e"] {
            assert_eq!(shard.zrem(key, vec!["a".to_string()]).unwrap(), 0);
            assert_eq!(shard.zscore(key, "a").unwrap(), None);
            assert_eq!(shard.zrank(key, "a").unwrap(), None);
            assert_eq!(shard.zrange(key, 0, -1).unwrap(), Vec::new());
            assert_eq!(shard.zcard(key).unwrap(), 0);
        }
    }

    #[test]
    fn zadd_counts_only_new_members() {
        let shard = Shard::new();
        // a member that appears twice in one call is counted once, and the last score wins
        assert_eq!(
            shard
                .zadd(
                    "k",
                    vec![
                        ("a".to_string(), 1.0),
                        ("b".to_string(), 2.0),
                        ("a".to_string(), 3.0),
                    ],
                )
                .unwrap(),
            2
        );
        assert_eq!(shard.zscore("k", "a").unwrap(), Some(3.0));

        // an existing member is not counted again; a new one is
        assert_eq!(
            shard
                .zadd("k", vec![("b".to_string(), 5.0), ("c".to_string(), 0.5)],)
                .unwrap(),
            1
        );
        assert_eq!(shard.zcard("k").unwrap(), 3);
        assert_eq!(shard.zscore("k", "b").unwrap(), Some(5.0));
    }

    #[test]
    fn zadd_on_expired_key_creates_new_zset() {
        let shard = expired_key_shard();
        assert_eq!(shard.zadd("e", vec![("a".to_string(), 1.0)]).unwrap(), 1);
        assert_eq!(shard.zcard("e").unwrap(), 1);
    }

    #[test]
    fn zrem_removes_members_and_deletes_empty_zset() {
        let shard = Shard::new();
        shard
            .zadd("k", vec![("a".to_string(), 1.0), ("b".to_string(), 2.0)])
            .unwrap();

        // one member is removed, and one is absent: the set is not empty
        assert_eq!(
            shard
                .zrem("k", vec!["a".to_string(), "zz".to_string()])
                .unwrap(),
            1
        );
        assert_eq!(shard.zcard("k").unwrap(), 1);

        // the last member goes: the key is deleted
        assert_eq!(shard.zrem("k", vec!["b".to_string()]).unwrap(), 1);
        assert_eq!(shard.zcard("k").unwrap(), 0);
        assert_eq!(shard.ttl("k"), -2);
    }

    #[test]
    fn zincrby_creates_and_increments() {
        let shard = Shard::new();
        // a missing key is created
        assert_eq!(shard.zincrby("k", "a", 2.5).unwrap(), 2.5);
        // an existing member is incremented
        assert_eq!(shard.zincrby("k", "a", 1.5).unwrap(), 4.0);
        // a new member in an existing set starts at 0
        assert_eq!(shard.zincrby("k", "b", -1.0).unwrap(), -1.0);
        assert_eq!(shard.zcard("k").unwrap(), 2);
        // an expired key is replaced
        let expired = expired_key_shard();
        assert_eq!(expired.zincrby("e", "a", 3.0).unwrap(), 3.0);
    }

    #[test]
    fn zrank_orders_by_score() {
        let shard = ranked_shard();
        assert_eq!(shard.zrank("k", "lo").unwrap(), Some(0));
        assert_eq!(shard.zrank("k", "mid").unwrap(), Some(1));
        assert_eq!(shard.zrank("k", "hi").unwrap(), Some(2));
        assert_eq!(shard.zrank("k", "zz").unwrap(), None);
    }

    #[test]
    fn zrange_by_rank_and_negative_indices() {
        let shard = ranked_shard();
        let lo = ("lo".to_string(), 1.0);
        let mid = ("mid".to_string(), 5.0);
        let hi = ("hi".to_string(), 9.0);

        assert_eq!(
            shard.zrange("k", 0, -1).unwrap(),
            vec![lo.clone(), mid.clone(), hi.clone()]
        );
        assert_eq!(shard.zrange("k", 0, 0).unwrap(), vec![lo.clone()]);
        assert_eq!(
            shard.zrange("k", -2, -1).unwrap(),
            vec![mid.clone(), hi.clone()]
        );
        assert_eq!(
            shard.zrange("k", 1, 100).unwrap(),
            vec![mid.clone(), hi.clone()]
        );
        assert_eq!(shard.zrange("k", -100, 0).unwrap(), vec![lo]);
    }

    #[test]
    fn zrange_empty_ranges() {
        let shard = ranked_shard();
        assert_eq!(shard.zrange("k", 2, 1).unwrap(), Vec::new());
        assert_eq!(shard.zrange("k", 10, 20).unwrap(), Vec::new());
        assert_eq!(shard.zrange("k", 0, -10).unwrap(), Vec::new());
    }

    #[test]
    fn zrank_and_zrange_with_nan_score_do_not_panic() {
        let shard = Shard::new();
        shard
            .zadd(
                "k",
                vec![("a".to_string(), f64::NAN), ("b".to_string(), 1.0)],
            )
            .unwrap();
        assert!(matches!(shard.zrank("k", "a"), Ok(Some(_))));
        // the order with a NaN score is not defined: only the length is checked
        assert_eq!(shard.zrange("k", 0, -1).unwrap().len(), 2);
    }
}
