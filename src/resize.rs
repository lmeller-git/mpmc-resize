use alloc::boxed::Box;
use core::{
    marker::PhantomData,
    ptr::{NonNull, null_mut},
};

use crossbeam_utils::CachePadded;

use crate::{
    BoundedCollection,
    sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering},
    utils::Backoff,
};

/// A dynamically resizable wrapper around a [`BoundedCollection`].
///
/// This type implements an algorithm that allows any [`BoundedCollection`] to be dynamically resized while preserving some of its properties.
///
/// ## Progress Guarantees:
///
/// - **Lock Freedom**: if the wrapped collection is lock-free, all corresponding operations on `Resizable` are also lock-free.
/// - **Obstruction Freedom**: if the wrapped collection exposes obstruction-free methods, all corresponding operations on `Resizable` are also obstruction-free.
///
/// `Resizable::resize` is blocking on the allocator and may fail while there are stale readers or writers.
///
/// ## Ordering and Consistency Guarantees:
///
/// - **Relaxed FIFO**: if the wrapped collection has FIFO ordering, `Resizable` has **k-FIFO** ordering with asymmetric delay and rank error.
/// - **Linearizability**: if the wrapped collection is linearizable, all operations on `Resizable` are also linearizable with respect to its relaxed FIFO specification.
/// - **Empty-Linearizability**: if the wrapped collection is linearizale, all operations on [`Resizable`] are empty-linearizable with respect to the wrapped collections specification.
///
/// If no call to `resize` happens, or in steady-state, `Resizable` has strict FIFO ordering and is strictly linearizable, given the same holds for the wrapped collection.
///
/// For more intormation on rank error and delay consult the crate level documentation.
#[derive(Debug)]
pub struct Resizable<Q> {
    cores: [AtomicPtr<Q>; 2],
    push_epoch: CachePadded<AtomicUsize>,
    pop_epoch: CachePadded<AtomicUsize>,
    active_pushes: CachePadded<[AtomicUsize; 2]>,
    active_reads: CachePadded<[AtomicUsize; 2]>,
    is_resizing: AtomicBool,
    _marker: PhantomData<Box<Q>>,
}

// Safety:
// If the wrapped `Q` is both Send and Sync, Resizable can also be Sync.
// It needs `Q` to be Send, because a call to `Resizable::resize` may deallocate a `Q` on any thread.
// All operations in this type are atomic.
unsafe impl<Q: Sync + Send> Sync for Resizable<Q> {}
// Safety:
// If the wrapped `Q` is Send, Resizable can also be Send.
// All operations in this type are atomic.
unsafe impl<Q: Send> Send for Resizable<Q> {}

impl<Q> Resizable<Q> {
    /// Constructs a new [`Resizable`] from two [`BoundedCollection`] objects.
    ///
    /// **Note:** Items contained in it are not reported by
    /// [`Resizable::len`] and not returned by [`Resizable::try_pop`], and are lost once the stale
    /// collection is replaced or freed by [`Resizable::resize`] or [`Resizable::try_shrink_stale`].
    /// Debug builds may panic in that case.
    #[inline]
    pub fn from_parts(active: Q, stale: Q) -> Self {
        // Safety:
        // - left and right are owned by this collection.
        // - left and right are created from `Box` allocations and may thus be dropped by it.
        unsafe {
            Self::from_raw_parts(
                NonNull::from(Box::leak(Box::new(active))),
                Box::into_raw(Box::new(stale)),
            )
        }
    }

    /// Constructs a new [`Resizable`] from two raw [`BoundedCollection`]s.
    ///
    /// For more information refer to [`Resizable::from_parts`].
    ///
    /// # Safety
    ///
    /// - `active`, and `stale` if non-null, must point to valid, initialized values of `Q`.
    /// - They must be allocations that can be freed with a call to `drop(Box::from_raw(_))`, e.g. obtained from [`Box::into_raw`].
    /// - `active` and `stale` must not point to the same allocation.
    /// - Ownership is transferred to the returned [`Resizable`]. The pointers must not be accessed or freed by the caller afterwards.
    #[cfg(any(loom, echeneis))]
    #[inline]
    pub unsafe fn from_raw_parts(active: NonNull<Q>, stale: *mut Q) -> Self {
        Self {
            cores: [AtomicPtr::new(active.as_ptr()), AtomicPtr::new(stale)],
            active_pushes: CachePadded::new([AtomicUsize::new(0), AtomicUsize::new(0)]),
            active_reads: CachePadded::new([AtomicUsize::new(0), AtomicUsize::new(0)]),
            push_epoch: CachePadded::new(AtomicUsize::new(0)),
            pop_epoch: CachePadded::new(AtomicUsize::new(0)),
            is_resizing: AtomicBool::new(false),
            _marker: PhantomData,
        }
    }

    /// Constructs a new [`Resizable`] from two raw [`BoundedCollection`]s.
    ///
    /// For more information refer to [`Resizable::from_parts`].
    ///
    /// # Safety
    ///
    /// - `active`, and `stale` if non-null, must point to valid, initialized values of `Q`.
    /// - They must be allocations that can be freed with a call to `drop(Box::from_raw(_))`, e.g. obtained from [`Box::into_raw`].
    /// - `active` and `stale` must not point to the same allocation.
    /// - Ownership is transferred to the returned [`Resizable`]. The pointers must not be accessed or freed by the caller afterwards.
    #[cfg(not(any(loom, echeneis)))]
    #[inline]
    pub const unsafe fn from_raw_parts(active: NonNull<Q>, stale: *mut Q) -> Self {
        Self {
            cores: [AtomicPtr::new(active.as_ptr()), AtomicPtr::new(stale)],
            active_pushes: CachePadded::new([AtomicUsize::new(0), AtomicUsize::new(0)]),
            active_reads: CachePadded::new([AtomicUsize::new(0), AtomicUsize::new(0)]),
            push_epoch: CachePadded::new(AtomicUsize::new(0)),
            pop_epoch: CachePadded::new(AtomicUsize::new(0)),
            is_resizing: AtomicBool::new(false),
            _marker: PhantomData,
        }
    }
}

impl<Q> Resizable<Q>
where
    Q: BoundedCollection,
{
    /// Constructs a new `Resizable` with capacity `size`.
    #[track_caller]
    #[must_use]
    #[inline]
    pub fn with_capacity(size: usize) -> Resizable<Q> {
        let active = NonNull::from(Box::leak(Box::new(Q::with_capacity(size))));
        // Safety:
        // `active` comes from a leaked `Box` and is owned by the returned `Resizable` only.
        unsafe { Self::from_raw_parts(active, null_mut()) }
    }

    /// Constructs a new `Resizable`
    #[track_caller]
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self::with_capacity(1)
    }
}

impl<Q> Default for Resizable<Q>
where
    Q: Default,
{
    #[inline]
    fn default() -> Self {
        Self::from_parts(Q::default(), Q::default())
    }
}

impl<Q> Drop for Resizable<Q> {
    #[inline]
    fn drop(&mut self) {
        let left = self.cores[0].swap(null_mut(), Ordering::Acquire);
        // We check for null here, becasue into_parts leave nulls.
        if !left.is_null() {
            // Safety:
            // No concurrent drops of this ds can happen.
            // This queue was allocated in `new` or in `grow_by` with `Box::into_raw` and was not deallocated since then.
            // we just checked that its non-null
            _ = unsafe { Box::from_raw(left) };
        }
        let right = self.cores[1].swap(null_mut(), Ordering::Acquire);
        if !right.is_null() {
            // Safety:
            // No concurrent drops of this ds can happen.
            // This queue was allocated in `new` or in `grow_by` with `Box::into_raw` and was not deallocated since then.
            // we just checked that its non-null
            _ = unsafe { Box::from_raw(right) };
        }
    }
}

// we need SeqCst on epoch atomics and active_* atomics on the synchronization points,
// because we have to synchronize between an asymmetric read/write - write/read pattern across the two

impl<Q> Resizable<Q>
where
    Q: BoundedCollection,
{
    /// Attempts to resize the capacity of the collection to `size` slots.
    ///
    /// **Note:** This method may block (on the allocator) or fail spuriously.
    /// Further a growth event may not be considered finished in regards of an other `resize` being possible until some time after the call to `resize`.
    ///
    /// Returns `true` on success or no-op, or `false` if the stale queue cannot be replaced yet.
    ///
    /// Failure can occur due to thread
    /// contention, incomplete migration of the previous resize,
    /// or other implementation-specific/spurious conditions.
    ///
    /// A collection is considered stale (and thus may be resized) once it has been observed as empty by a call to [`Resizable::try_pop`], [`Resizable::pop_mut`], [`Resizable::clear`] or [`Resizable::try_shrink_stale_mut`].
    #[inline]
    pub fn resize(&self, size: usize) -> bool {
        size != 0
            && self.try_replace_stale_and(
                || Box::leak(Box::new(Q::with_capacity(size))),
                || {
                    #[cfg(loom)]
                    crate::sync::atomic::fence(Ordering::SeqCst);
                    self.push_epoch.fetch_add(1, Ordering::SeqCst);
                },
            )
    }

    /// Attempts to free the stale collection.
    ///
    /// For more information refer to [`Resizable::resize`].
    #[inline]
    pub fn try_shrink_stale(&self) -> bool {
        self.try_replace_stale_and(null_mut, || {})
    }

    /// Attempts to replace the currently stale queue with `build_q()`, then calls `then()` on success, before finishing the resize.
    ///
    /// Returns `true` on success or no-op, or `false` if the stale queue cannot be replaced yet.
    ///
    /// Failure can occur due to thread
    /// contention, incomplete migration of the previous resize,
    /// or other implementation-specific/spurious conditions.
    ///
    /// A collection is considered stale (and thus may be resized) once it has been observed as empty by a call to [`Resizable::try_pop`], [`Resizable::pop_mut`], [`Resizable::clear`] or [`Resizable::try_shrink_stale_mut`].
    fn try_replace_stale_and(&self, build_q: impl FnOnce() -> *mut Q, then: impl FnOnce()) -> bool {
        /// Releases the lock when dropped.
        struct ResizeGuard<'a>(&'a AtomicBool);

        impl Drop for ResizeGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }

        // loom only models `SeqCst` fences correctly, other accesses are degraded.
        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        let push_epoch = self.push_epoch.load(Ordering::SeqCst);
        let pop_epoch = self.pop_epoch.load(Ordering::SeqCst);

        if pop_epoch != push_epoch {
            return false;
        }

        let old_idx = (push_epoch + 1) % 2;

        // wait on any stale readers of the old queue.
        // Note that at any point during AND after this check other threads may still register as NEW readers on the OLD queue;
        // This is safe, because they will revalidate the epoch after registration and NOT actually read the underlying queue.
        // However this means that we may spuriously fail for longer than strictly necessary to ensure noone is actually reading the old queue.
        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        if self.active_reads[old_idx].load(Ordering::SeqCst) != 0
            || self.active_pushes[old_idx].load(Ordering::SeqCst) != 0
        {
            return false;
        }

        if self.is_resizing.swap(true, Ordering::AcqRel) {
            return false;
        }

        let guard = ResizeGuard(&self.is_resizing);

        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        if self.push_epoch.load(Ordering::SeqCst) != push_epoch {
            // could happen if an entire resize happens between load and this check
            return false;
        }

        // at this point we know that
        // a) no concurrent resize is happening
        // b) since pop_epoch == push_epoch the old queue is empty.
        // c) since (b) and active_* were both 0 at some point t, all conccurrent ops that are registered on active_*[old_idx] will now revalidate their epoch before accessing the queue

        let new_queue = build_q();

        // Safety:
        // since pop_epoch == push_epoch all concurrent threads acces the queue at push_epoch % 2.
        // pop ensures that no pushes are in flight to the old queue anymore and that it is empty. We can safely drop it.
        let old_queue = self.cores[old_idx].swap(new_queue, Ordering::AcqRel);

        then();

        drop(guard);

        if !old_queue.is_null() {
            // Safety:
            // old_queue was consrutcted from a Box::into_raw and is dropped only once, as ensured by epoch guards.
            // it is non-null.
            let q = unsafe { Box::from_raw(old_queue) };

            #[cfg(not(any(loom, shuttle)))]
            debug_assert!(q.try_pop().is_none());
            #[cfg(any(loom, shuttle))]
            assert!(q.try_pop().is_none());
        }

        true
    }
}

impl<Q> Resizable<Q> {
    fn get_queue(&self, epoch: usize) -> &Q {
        let queue = self.cores[epoch % 2].load(Ordering::Acquire);
        // Safety:
        // It is guranteed by `resize` that no concurrent mutable access can happen to any queue in cores.
        // It is safe to access it concurrently via shared ref, as long as queue core is Sync.
        unsafe { &*queue }
    }

    fn register_push(&self, target_epoch: usize) -> bool {
        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        self.active_reads[target_epoch % 2].fetch_add(1, Ordering::SeqCst);

        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        let current_push = self.push_epoch.load(Ordering::SeqCst);

        // It is safe to read if the target epoch is still structurally active
        if target_epoch != current_push {
            self.deregister_reader(target_epoch);
            return false;
        }
        true
    }

    fn register_pop(&self, target_epoch: usize) -> bool {
        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        self.active_reads[target_epoch % 2].fetch_add(1, Ordering::SeqCst);

        #[cfg(loom)]
        crate::sync::atomic::fence(Ordering::SeqCst);
        let current_pop = self.pop_epoch.load(Ordering::SeqCst);

        // It is safe to read if the target epoch is still structurally active
        if target_epoch != current_pop {
            self.deregister_reader(target_epoch);
            return false;
        }
        true
    }

    fn deregister_reader(&self, epoch: usize) {
        self.active_reads[epoch % 2].fetch_sub(1, Ordering::Release);
    }
}

impl<Q> Resizable<Q>
where
    Q: BoundedCollection,
{
    fn try_pop_from(
        &self,
        epoch: usize,
        registration: impl Fn(&Self, usize) -> bool,
    ) -> Result<Option<Q::Item>, ()> {
        if !registration(self, epoch) {
            return Err(());
        }

        let item = self.get_queue(epoch).try_pop();

        self.deregister_reader(epoch);

        Ok(item)
    }
}

impl<Q> Resizable<Q>
where
    Q: BoundedCollection,
{
    /// Attempts to push an item into the collection.
    /// Returns the item as an error if the collection is full.
    #[inline]
    pub fn try_push(&self, item: Q::Item) -> Result<(), Q::Item> {
        let mut backoff = Backoff::new();
        loop {
            let push_epoch = self.push_epoch.load(Ordering::Acquire);
            self.active_pushes[push_epoch % 2].fetch_add(1, Ordering::SeqCst);

            #[cfg(loom)]
            crate::sync::atomic::fence(Ordering::SeqCst);
            if self.push_epoch.load(Ordering::SeqCst) == push_epoch {
                let r = self.get_queue(push_epoch).try_push(item);

                self.active_pushes[push_epoch % 2].fetch_sub(1, Ordering::Release);
                return r;
            }
            self.active_pushes[push_epoch % 2].fetch_sub(1, Ordering::Release);
            backoff.backoff();
        }
    }

    /// Attempts to pop an item from the collection.
    /// Returns `None` if the collection is empty.
    #[inline]
    pub fn try_pop(&self) -> Option<Q::Item> {
        #[cfg(any(shuttle, loom))]
        let mut backoff = Backoff::new();

        // if push_epoch != pop_epoch, we need to drain the old queue.
        // In order to provide `empty-linearizability` we do a double collect over BOTH queues.
        //
        // If push_epoch == pop_epoch we only need to do another sweep IF push_epoch has changed by the end of this call
        for _ in 0..2 {
            loop {
                #[cfg(loom)]
                crate::sync::atomic::fence(Ordering::SeqCst);
                let push_epoch = self.push_epoch.load(Ordering::SeqCst);
                let pop_epoch = self.pop_epoch.load(Ordering::SeqCst);

                if pop_epoch != push_epoch {
                    // drain old buffer

                    // it is safe to call get_queue on pop_epoch here, since no resize can happen while we have not updated pop_epoch and reads on this epoch are happening
                    let Ok(item) = self.try_pop_from(pop_epoch, Self::register_pop) else {
                        #[cfg(any(shuttle, loom))]
                        backoff.backoff();
                        continue;
                    };

                    if item.is_some() {
                        return item;
                    }

                    #[cfg(loom)]
                    crate::sync::atomic::fence(Ordering::SeqCst);
                    if self.active_pushes[pop_epoch % 2].load(Ordering::SeqCst) == 0 {
                        let Ok(item) = self.try_pop_from(pop_epoch, Self::register_pop) else {
                            #[cfg(any(shuttle, loom))]
                            backoff.backoff();
                            continue;
                        };

                        if item.is_some() {
                            return item;
                        }

                        #[cfg(loom)]
                        crate::sync::atomic::fence(Ordering::SeqCst);
                        _ = self.pop_epoch.compare_exchange_weak(
                            pop_epoch,
                            pop_epoch + 1,
                            Ordering::SeqCst,
                            Ordering::Relaxed,
                        );

                        #[cfg(any(shuttle, loom))]
                        backoff.backoff();
                        continue;
                    }

                    // at this point the old queue did not contain any items, even though items are in-flight. At this point the new container may already contain items.
                    // We face a tradeoff:
                    //
                    // a) continue in the inner loop and block on the active_pushers -> violates non-blocking/obstruction-freedom guarantees
                    // b) check the new container -> opens up the possibilty for item reordering, even in spsc scenarios, i.e. violates FIFO guarantees + linearizability
                    // It is worth noting here that the extend of reordering per item (i.e. the rank error) is bounded exactly by the number of threads concurrently executing `push`
                    // and the number of items reordered (i.e. the delay) is bounded by exactly those threads calling `pop` in this scenario.
                    // In practice the rank error and delay are much lower, because a specific schedule is reuqired for a reordering to happen.
                    // c) bail, even though the container is non-empty -> violates linearizability (and emptiness assumptions) in that case.
                    // Even worse: if some active_pusher is indefinitely dead, we will henceforth only bail. Thus this option implicitly blocks on the stalled pusher.
                    //
                    // c is of course unaccaptable.
                    //
                    // This would be circumventeable iff a helping mechanims where added or the old container were inactivated,
                    // both of which is not possible given the opaque inner container type and without large changes to the algorithm.
                    //
                    // the fundamental question is:
                    // Do we want complete lock-freedom in `push` and `pop`, or do we want strict 0-FIFO ordering + linearizability always.
                    // This tradeoff may fall differently in different contexts, however it seems reasonable to relax strict FIFO guarantees and linearizability
                    // and accept N-FIFO semantics while resizing the queue. N-FIFO semantics should in practice keep most of the benefits of 0-FIFO, while still preserving lock-freedom.
                    // Note that we do still preserve `empty-linearizability` here by double collecting:
                    // if the first iteration turns out to be double None, we have two possibilities:
                    // a) the old queue was truly empty at the point of popping from the new queue
                    // b) the old queue was non-empty at that point
                    // if the second iteration returns an item, this doesnt matter
                    // if it returns None also (for the old queue), then we have know that a was correct OR the item was popped by someone else, in which case we are also safe.
                }

                let Ok(item) = self.try_pop_from(push_epoch, Self::register_push) else {
                    #[cfg(any(shuttle, loom))]
                    backoff.backoff();
                    continue;
                };

                if item.is_none() && push_epoch != self.push_epoch.load(Ordering::Acquire) {
                    #[cfg(any(shuttle, loom))]
                    backoff.backoff();
                    continue;
                }

                if item.is_some() || push_epoch == pop_epoch {
                    return item;
                }

                // else do the second collect pass if we come from the slow path
                #[cfg(any(loom, shuttle))]
                backoff.backoff();
                break;
            }
        }

        // there was a linearizable time point during the iteration where both collections where truly empty
        None
    }

    /// Returns the total capacity of the collection.
    ///
    /// The capacity of a [`Resizable`] is the [`BoundedCollection::capacity`] of the currently active sub-collection.
    ///
    /// Note that the capacity of a [`Resizable`] may be smaller than its length.
    #[must_use]
    #[inline]
    pub fn capacity(&self) -> usize {
        // the capacity of the currently active collection, i.e. the number of elements that can be pushed directly after resize
        loop {
            let push_epoch = self.push_epoch.load(Ordering::Acquire);
            if !self.register_push(push_epoch) {
                continue;
            }
            let cap = self.get_queue(push_epoch).capacity();
            self.deregister_reader(push_epoch);
            return cap;
        }
    }

    /// Returns the current length of the collection.
    ///
    /// The length of a [`Resizable`] is the total [`BoundedCollection::len`] of all sub-collections, in other words the total no=umber of items contained in it.
    ///
    /// Note that the length of a [`Resizable`] may be larger than its capacity.
    ///
    /// The returned value may be stale under concurrent access and should not be used for synchronization.
    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        // the total elements in the collections. Note that len can be > capacity.
        loop {
            let push_epoch = self.push_epoch.load(Ordering::Acquire);
            if !self.register_push(push_epoch) {
                continue;
            }

            let pop_epoch = self.pop_epoch.load(Ordering::Acquire);
            let pop_len = if pop_epoch != push_epoch {
                if !self.register_pop(pop_epoch) {
                    self.deregister_reader(push_epoch);
                    continue;
                }

                let pop_len = self.get_queue(pop_epoch).len();
                self.deregister_reader(pop_epoch);
                pop_len
            } else {
                0
            };

            let len = self.get_queue(push_epoch).len() + pop_len;
            self.deregister_reader(push_epoch);
            return len;
        }
    }

    /// Indicates whether the collection is empty.
    ///
    /// A [`Resizable`] is empty if a call to [`Resizable::try_pop`] would fail.
    ///
    /// The returned value may be stale under concurrent access and should not be used for synchronization.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        // the collection is empty if pop() returns None
        loop {
            let push_epoch = self.push_epoch.load(Ordering::Acquire);
            if !self.register_push(push_epoch) {
                continue;
            }

            let pop_epoch = self.pop_epoch.load(Ordering::Acquire);
            let pop_is_empty = if pop_epoch != push_epoch {
                if !self.register_pop(pop_epoch) {
                    self.deregister_reader(push_epoch);
                    continue;
                }

                let pop_is_empty = self.get_queue(pop_epoch).is_empty();
                self.deregister_reader(pop_epoch);
                pop_is_empty
            } else {
                true
            };

            let is_empty = self.get_queue(push_epoch).is_empty() && pop_is_empty;
            self.deregister_reader(push_epoch);
            return is_empty;
        }
    }

    /// Indicates whether the collection is full.
    ///
    /// A [`Resizable`] is full, if a call to [`Resizable::try_push`] would fail.
    ///
    /// The returned value may be stale under concurrent access and should not be used for synchronization.
    #[must_use]
    #[inline]
    pub fn is_full(&self) -> bool {
        // the collection is full if push() fails
        loop {
            let push_epoch = self.push_epoch.load(Ordering::Acquire);
            if !self.register_push(push_epoch) {
                continue;
            }
            let is_full = self.get_queue(push_epoch).is_full();
            self.deregister_reader(push_epoch);

            return is_full;
        }
    }
}

// convenience methods

#[cfg(not(any(loom, shuttle, echeneis)))]
impl<Q> Resizable<Q> {
    /// Deconstructs a [`Resizable`] into its components.
    ///
    /// Returns the currently active and stale raw collections currently used by this object.
    ///
    /// The stale collection may be `None`.
    #[inline]
    pub fn into_parts(self) -> (Box<Q>, Option<Box<Q>>) {
        use core::mem::ManuallyDrop;

        let mut this = ManuallyDrop::new(self);

        let push_epoch = *this.push_epoch.get_mut();

        // Safety:
        // No concurrent owners of this can happen.
        // This collection was allocated in `new` or in `grow_by` with `Box::into_raw` and was not deallocated since then.
        // the collection will be dropped after this.
        unsafe {
            (
                Box::from_raw(*this.cores[push_epoch % 2].get_mut()),
                this.cores[(push_epoch + 1) % 2]
                    .get_mut()
                    .as_mut()
                    .map(|ptr| Box::from_raw(ptr as *mut Q)),
            )
        }
    }

    /// Returns mutable references to the active and the stale collection.
    ///
    /// The stale collection may be `None`.
    ///
    /// **Note:** items pushed into the stale collection while no resize is being migrated are not reported by
    /// [`Resizable::len`] and not returned by [`Resizable::try_pop`], and are lost once the stale
    /// collection is replaced or freed. Debug builds may panic in that case.
    #[inline]
    pub fn parts_mut(&mut self) -> (&mut Q, Option<&mut Q>) {
        let push_epoch = *self.push_epoch.get_mut();
        // Safety:
        // We are the only one accessing the wrapped collections.
        // No need for synchronization.
        // left and right can only be null during Drop.
        unsafe {
            (
                &mut **self.cores[push_epoch % 2].get_mut(),
                self.cores[(push_epoch + 1) % 2].get_mut().as_mut(),
            )
        }
    }

    /// Returns a mutable reference to the currently active raw collection.
    #[inline]
    pub fn current_mut(&mut self) -> &mut Q {
        // Safety:
        // We are the only one accessing the wrapped collections.
        // No need for synchronization.
        // left and right can only be null during Drop.
        unsafe { &mut **self.cores[*self.push_epoch.get_mut() % 2].get_mut() }
    }

    /// Returns a mutable reference to the currently stale raw collection, if it exists.
    ///
    /// **Note:** items pushed into the stale collection while no resize is being migrated are not reported by
    /// [`Resizable::len`] and not returned by [`Resizable::try_pop`], and are lost once the stale
    /// collection is replaced or freed. Debug builds may panic in that case.
    #[inline]
    pub fn stale_mut(&mut self) -> Option<&mut Q> {
        // Safety:
        // We are the only one accessing the wrapped collections.
        // No need for synchronization.
        // left and right can only be null during Drop.
        unsafe {
            self.cores[(*self.push_epoch.get_mut() + 1) % 2]
                .get_mut()
                .as_mut()
        }
    }
}

#[cfg(not(any(loom, shuttle, echeneis)))]
impl<Q> Resizable<Q>
where
    Q: BoundedCollection,
{
    /// Attempts to pop an item from the collection.
    ///
    /// This method cicumvents the logic synchronization of [`Resizable::try_pop`].
    #[inline]
    pub fn pop_mut(&mut self) -> Option<Q::Item> {
        let pop_idx = *self.pop_epoch.get_mut() % 2;
        let push_idx = *self.push_epoch.get_mut() % 2;

        if pop_idx == push_idx {
            self.current_mut().try_pop()
        } else {
            let parts = self.parts_mut();
            let stale = parts.1.as_ref().expect("If push and pop epoch are not equal, both sub-collections are guaranteed to be non-null.");
            let r = stale.try_pop().or_else(|| parts.0.try_pop());

            // `is_empty` is exact under under exclusive access.
            if stale.is_empty() {
                *self.pop_epoch.get_mut() += 1;
            }

            r
        }
    }

    /// Attmepts to push an item into the collection.
    ///
    /// This method cicumvents the synchronization logic of [`Resizable::try_push`].
    #[inline]
    pub fn push_mut(&mut self, item: Q::Item) -> Result<(), Q::Item> {
        self.current_mut().try_push(item)
    }

    /// Clears the collection.
    #[inline]
    pub fn clear(&mut self) {
        let (active, stale) = self.parts_mut();

        while active.try_pop().is_some() {}
        if let Some(stale) = stale {
            while stale.try_pop().is_some() {}
        }

        *self.pop_epoch.get_mut() = *self.push_epoch.get_mut();
    }

    /// Migrates all remaining stale items in the old queue into the currently active queue, while ensuring enough capacity.
    ///
    /// A subsequent call to [`Self::resize`] will succeed.
    #[inline]
    pub fn migrate(&mut self) {
        let pop_epoch = *self.pop_epoch.get_mut();
        let push_epoch = *self.push_epoch.get_mut();

        if pop_epoch == push_epoch {
            return;
        }

        let (push_queue, Some(pop_queue)) = self.parts_mut() else {
            return;
        };

        if pop_queue.is_empty() {
            *self.pop_epoch.get_mut() = push_epoch;
            return;
        }

        let total_items = pop_queue.len() + push_queue.len();
        let empty_collection = Q::with_capacity(total_items);

        while let Some(item) = pop_queue.try_pop() {
            let r = empty_collection.try_push(item);
            debug_assert!(
                r.is_ok(),
                "The new collection is empty and has enough capacity for all items"
            );
        }

        while let Some(item) = push_queue.try_pop() {
            let r = empty_collection.try_push(item);
            debug_assert!(
                r.is_ok(),
                "The new collection is empty and has enough capacity for all items"
            );
        }

        let new_queue = Box::into_raw(Box::new(empty_collection));

        // Safety:
        // since pop_epoch == push_epoch all concurrent threads access the queue at push_epoch % 2.
        // pop ensures that no pushes are in flight to the old queue anymore and that it is empty. We can safely drop it.
        let old_queue = core::mem::replace(self.cores[pop_epoch % 2].get_mut(), new_queue);

        *self.push_epoch.get_mut() += 1;
        *self.pop_epoch.get_mut() = push_epoch + 1;

        // Safety:
        // old_queue was consrtucted from a Box::into_raw and is dropped only once, as ensured by epoch guards
        let _q = unsafe { Box::from_raw(old_queue) };
    }

    /// Drains all remaining items in the collection.
    /// Returns an iterator over the drained items.
    ///
    /// Items are yielded in FIFO order.
    /// All remaining items are dropped if the [`Drain`] is dropped.
    #[inline]
    pub fn drain(&mut self) -> Drain<'_, Q, impl Iterator<Item = &mut Q>> {
        // Note: we do not increment pop_epoch here, because a leaked Drain leaves items in the collection.
        let (active, stale) = self.parts_mut();

        Drain {
            cores: stale.into_iter().chain(core::iter::once(active)),
            next_up: None,
        }
    }

    /// Attempts to free the stale collection.
    ///
    /// Does not have to synchronize with concurrent accesses like [`Resizable::try_shrink_stale`] and may complete an ongoing resize.
    ///
    /// For more information refer to [`Resizable::try_shrink_stale`].
    #[inline]
    pub fn try_shrink_stale_mut(&mut self) -> bool {
        let push_epoch = *self.push_epoch.get_mut();
        let pop_epoch = *self.pop_epoch.get_mut();

        if push_epoch != pop_epoch {
            let (_, Some(stale)) = self.parts_mut() else {
                // already null, nothign to shrink
                return true;
            };

            if stale.is_empty() {
                *self.pop_epoch.get_mut() += 1;
            } else {
                // there are still items in stale, we should not drop them
                return false;
            }
        }

        let old_idx = (push_epoch + 1) % 2;
        let old_queue = core::mem::replace(self.cores[old_idx].get_mut(), null_mut());

        if !old_queue.is_null() {
            // Safety:
            // old_queue was constructed from a Box::into_raw and is dropped only once, as we have exclusive access.
            // it is non-null.
            let q = unsafe { Box::from_raw(old_queue) };

            #[cfg(not(any(loom, shuttle)))]
            debug_assert!(q.try_pop().is_none());
            #[cfg(any(loom, shuttle))]
            assert!(q.try_pop().is_none());
        }

        true
    }
}

#[cfg(not(any(loom, shuttle, echeneis)))]
impl<Q: BoundedCollection> Extend<Q::Item> for Resizable<Q> {
    #[inline]
    fn extend<I: IntoIterator<Item = Q::Item>>(&mut self, iter: I) {
        for item in iter {
            if let Err(item) = self.push_mut(item) {
                // we ran out of space
                // ensure that we can resize
                self.migrate();
                let cap = self.capacity();
                // make more space
                let r = self.resize(cap * 2);
                debug_assert!(r, "resize is promised to succeed after a call to migrate");
                _ = self.push_mut(item);
            }
        }
    }
}

/// An iterator that drains all remaining items from multiple collections.
///
/// All remaining items are dropped on [`Drain::drop`].
pub struct Drain<'a, Q: BoundedCollection, I: Iterator<Item = &'a mut Q>> {
    cores: I,
    next_up: Option<&'a mut Q>,
}

impl<'a, Q: BoundedCollection, I: Iterator<Item = &'a mut Q>> Iterator for Drain<'a, Q, I> {
    type Item = Q::Item;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(current) = &mut self.next_up {
            if let Some(item) = current.try_pop() {
                return Some(item);
            }
        }

        for next in self.cores.by_ref() {
            if let Some(item) = next.try_pop() {
                self.next_up.replace(next);
                return Some(item);
            }
        }

        None
    }
}

impl<'a, Q: BoundedCollection, I: Iterator<Item = &'a mut Q>> Drop for Drain<'a, Q, I> {
    #[inline]
    fn drop(&mut self) {
        for _ in self {}
    }
}

/// An iterator over a [`Resizable`]
pub struct IntoIter<Q: BoundedCollection> {
    old: Option<Box<Q>>,
    new: Option<Box<Q>>,
}

impl<Q: BoundedCollection> Iterator for IntoIter<Q> {
    type Item = Q::Item;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(old_q) = &mut self.old {
            if let Some(item) = old_q.try_pop() {
                return Some(item);
            }
            self.old = None;
        }

        self.new.as_mut().and_then(|q| q.try_pop())
    }
}

#[cfg(not(any(loom, shuttle, echeneis)))]
impl<Q: BoundedCollection> IntoIterator for Resizable<Q> {
    type IntoIter = IntoIter<Q>;
    type Item = Q::Item;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        let (active, stale) = self.into_parts();

        // stale may be empty, but we should pop items from it first in any case since we assume FIFO ordering.
        IntoIter {
            old: stale,
            new: Some(active),
        }
    }
}
