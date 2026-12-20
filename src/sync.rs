//! State that the threads of the check share: caches that fill as they are asked, and locks.

use std::hash::{BuildHasher, Hash};
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use hashbrown::{Equivalent, HashTable};
use rustc_hash::FxBuildHasher;

/// The number of parts of a cache, each with its own lock, so that threads seldom wait for each other.
const SHARDS: usize = 64;

/// A cache that threads share: the value of each key is computed when it is first asked for.
///
/// Two threads that ask for the same key at once both compute it, and the value of either is kept, so
/// the value of a key must depend on the key alone. No lock is held while a value is computed, as
/// computing it can read the cache.
pub(crate) struct Memo<K, V> {
    shards: [RwLock<HashTable<(K, V)>>; SHARDS],
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| RwLock::default()),
        }
    }
}

impl<K: Hash + Eq, V: Clone> Memo<K, V> {
    fn shard(&self, hash: u64) -> &RwLock<HashTable<(K, V)>> {
        // The map of the shard uses the low and the high bits of the hash, so the middle ones pick it.
        let shard = (hash >> 32) % SHARDS as u64;
        &self.shards[usize::try_from(shard).unwrap_or(0)]
    }

    /// Get the value cached for a key.
    pub(crate) fn get<Q>(&self, key: &Q) -> Option<V>
    where
        Q: Hash + Equivalent<K> + ?Sized,
    {
        let hash = FxBuildHasher.hash_one(key);
        read(self.shard(hash))
            .find(hash, |(stored, _)| key.equivalent(stored))
            .map(|(_, value)| value.clone())
    }

    /// Cache the value of a key.
    pub(crate) fn insert(&self, key: K, value: V) {
        let hash = FxBuildHasher.hash_one(&key);
        write(self.shard(hash))
            .entry(
                hash,
                |(stored, _)| *stored == key,
                |(stored, _)| FxBuildHasher.hash_one(stored),
            )
            .or_insert((key, value));
    }

    /// Every key with the value cached for it, in no order.
    pub(crate) fn entries(&self) -> Vec<(K, V)>
    where
        K: Clone,
    {
        self.shards
            .iter()
            .flat_map(|shard| {
                read(shard)
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

/// Lock for reading. A thread that panics ends the check, so a poisoned lock is never read after it.
pub(crate) fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// Lock for writing, as `read`.
pub(crate) fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

/// Lock a mutex, as `read`.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
