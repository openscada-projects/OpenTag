//! Locks that outlive a panic. The engine catches a panic in one of its parts, logs it and starts that part again. The lock it
//! held is poisoned from then on; the other parts go on with the data as it is instead of failing one after the other.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lock for reading.
pub fn rlock<T: ?Sized>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}

/// Lock for writing.
pub fn wlock<T: ?Sized>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_a_panic_left_behind_is_still_usable() {
        let (m, l) = (Mutex::new(1), RwLock::new(1));
        std::thread::scope(|s| {
            let panicked = s.spawn(|| {
                let _held = (lock(&m), wlock(&l));
                panic!("while both are held");
            });
            assert!(panicked.join().is_err());
        });
        assert!(m.is_poisoned() && l.is_poisoned());
        *lock(&m) += 1;
        *wlock(&l) += 1;
        assert_eq!((*lock(&m), *rlock(&l)), (2, 2));
    }
}
