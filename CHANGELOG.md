# Version 0.2.1

- [FIXED]: Fix cfgs on Resizable::new.

# Version 0.2.0

- [FIXED]: Resizable::migrate doesnt allocate a zero cap collection anymore.
- [FIXED]: a panic during Resizable::resize caused all subsequent calls to resize to fail.
- [CHANGED]: Resizable no longer implements BoundedCollection. Its methods are now inherent.
- [CHANGED]: Resizable::into_parts and Resizable::parts_mut now return the active collection and an optional stale collection.
- [CHANGED]: the stale collection is only allocated once needed. Resizable::new and Resizable::with_capacity no longer allocate it.
- [CHANGED]: Resizable::try_shrink_stale and Resizable::try_shrink_stale_mut now free the stale collection instead of replacing it with one of capacity 1.
- [REMOVED]: remove Resizable::into_current. Use Resizable::into_parts instead.
- [ADDED]: add Resizable::from_raw_parts and Resizable::stale_mut.

# Version 0.1.6

- [FIXED]: Resizable was Sync if the wrapped collection was Sync but not Send, although Resizable::resize may drop it on any thread.

# Version 0.1.5

- [FIXED]: Resizable::extend did not call Resizable::resize in release builds, silently dropping items.
- [FIXED]: Upgrade some atomic orderings in Resizable.
- [FIXED]: Resizable::pop_mut silently dropped items if both collections contained items.
- [FIXED]: Resizable::drain did not expect FIFO ordering in all cases.
- [CHANGED]: Resizable pop_mut and Resizable::clear methods may now finish ongoing resizes.
- [ADDED]: Add Resizable::try_shrink_stale_mut and Resizable::try_shrink_stale.

# Version 0.1.4

- [FIXED]: race in Resizable::resize
- [ADDED]: add Resizable::drain

# Version 0.1.3

- [FIXED]: race in Resizable::resize on stale accesses to old sub collection.

# Version 0.1.2

- [CHANGED]: Resizable::resize now only blocks on allocator. Previous blocks on stale readers are now failures.
