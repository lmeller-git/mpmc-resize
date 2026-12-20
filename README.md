[![Codecov](https://codecov.io/github/lmeller-git/mpmc-resize/coverage.svg?branch=main)](https://codecov.io/gh/lmeller-git/mpmc-resize)
![CI Test](https://github.com/lmeller-git/mpmc-resize/actions/workflows/test.yml/badge.svg?branch=main)
![Safety Test](https://github.com/lmeller-git/mpmc-resize/actions/workflows/safety.yml/badge.svg?branch=main)
![no_std Test](https://github.com/lmeller-git/mpmc-resize/actions/workflows/nostd.yml/badge.svg?branch=main)
[![Crates.io](https://img.shields.io/crates/v/mpmc-resize)](https://crates.io/crates/mpmc-resize)
[![Docs.rs](https://docs.rs/mpmc-resize/badge.svg)](https://docs.rs/mpmc-resize)


# mpmc-resize

A construction that transforms a bounded collection into a resizable collection.

<!-- cargo-rdme start -->

This crate implements a generic construction which allows dynamically resizing a wrapped datastructure, while preserving some key properties.

### Property Preservation

#### Progress Guarantees:

- **Lock Freedom**: if the wrapped collection is lock-free, all corresponding operations on [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) are also lock-free.
- **Obstruction Freedom**: if the wrapped collection exposes obstruction-free methods, all corresponding operations on [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) are also obstruction-free.

[`Resizable::resize`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.resize) may block on the allocator.

#### Ordering and Consistency Guarantees:

- **Relaxed FIFO**: if the wrapped collection has FIFO ordering, [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) has **k-FIFO** ordering.
- **Linearizability**: if the wrapped collection is linearizable, all operations on [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) are also linearizable with respect to its relaxed FIFO specification.
- **Empty-Linearizability**: if the wrapped collection is linearizale, all operations on [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) are empty-linearizable with respect to the wrapped collections specification.

Under FIFO ordering the relaxation is bounded as folows:

For any item `x`, its rank displacement is bounded by:

 **rank_error**<sub>x</sub> ≤ *K*

And its delay by:

 **delay**<sub>x</sub> ≤ *P*

where
 - *K* is the number of concurrent calls to `try_push`
 - *P* is the number of concurren calls to `try_pop` overlapping with the $K$ executions

> [!NOTE]
> All ordering claims and relaxation bounds are made in the context of collections with FIFO ordering or no ordering.
> Wrapping collections with different specifications may result in unbounded relaxation of those specifications.

For the reasoning behind this bound consult the document [`docs/Relaxation.md`](https://github.com/lmeller-git/mpmc-resize/tree/main/docs/Relaxation.md).

If no call to [`Resizable::resize`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.resize) happens, or in steady-state, [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) preserves the ordering specification of the wrapped data structure strictly and is strictly linearizable, given the same holds for the wrapped collection.

### Limitations

#### Overhead

Preserving lock-free progress guarantees and linearizability across dynamic epoch shifts introduces some operational overhead:

- **Steady-State:** In a single-producer single-consumer (SPSC) scenario with no active resizes, wrapping a queue (e.g., `Resizable<ArrayQueue>`) achieves roughly **40% of the throughput** of the raw underlying queue.
- **Active Resizing:** Compared to a small fixed capacity queue a `Resizable` queue may exhibit higher throughput than the raw queue if it is allowed to `resize`.
- **Reordering in practice:** Item reordering is rare in practice and depends strongly on the number of threads concurrently invoking [`BoundedCollection::try_pop`](https://docs.rs/mpmc-resize/latest/mpmc_resize/trait.BoundedCollection.html#tymethod.try_pop) and [`BoundedCollection::try_push`](https://docs.rs/mpmc-resize/latest/mpmc_resize/trait.BoundedCollection.html#tymethod.try_push) during an active [`Resizable::resize`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.resize).

Benchmarks can be found in `benches/main_benchmarks.rs`, main findings are recorded in [`benches/README.md`](https://github.com/lmeller-git/mpmc-resize/tree/main/benches/README.md).

#### Memory Overhead

After a call to [`Resizable::resize`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.resize), [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) keeps two instances of the wrapped queue alive. A stale queue is only deallocated on the next successfull call to [`Resizable::resize`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.resize).
Thus a transiently allocated queue with a high capacity may be kept alive longer than strictly necessary.
If this is not acceptable, [`Resizable::try_shrink_stale`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.try_shrink_stale) or [`Resizable::try_shrink_stale_mut`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html#method.try_shrink_stale_mut) may be used.

#### Resizing Frequency

The maximum frequency of successful resizes is currently bounded by the speed with which stale accesses get processed.
Before a second resize can happen, all items of the old raw collection must be removed and all accesses must be concluded.

If a thread gets permanently preempted while accessing a stale raw collection, no further items get removed, then no resize can happen again.

### Usage

To use [`Resizable`](https://docs.rs/mpmc-resize/latest/mpmc_resize/resize/struct.Resizable.html) on your type, you must implement [`BoundedCollection`](https://docs.rs/mpmc-resize/latest/mpmc_resize/trait.BoundedCollection.html) for it.

```rust
// Create a Resizable wrapping your datastructure
let container = Resizable::<MyQueue<i32>>::with_capacity(2);

// It implements all operations of a BoundedCollection
assert!(container.try_push(42).is_ok());
assert!(container.try_push(10).is_ok());
assert!(container.is_full());

// The container can now be dynamically resized, even if the wrapped datastructure cannot
assert!(container.resize(4));
assert!(!container.is_full());

assert!(container.try_push(30).is_ok());
assert_eq!(container.try_pop(), Some(42));
```

For more info on how to implement [`BoundedCollection`](https://docs.rs/mpmc-resize/latest/mpmc_resize/trait.BoundedCollection.html), refer to its documentation.

### Platform Support

All platforms supporting native atomic operations are supported.

The feature `atomic-fallback` may be used, if no native atomic operations are available.

### Feature Flags

- `std`: Enables `std` support.
- `atomic-fallback`:  Uses the `portable-atomic` fallback feature if native atomics are missing. It is discouraged to use this feature, as fallback atomics internally rely on locks.
- `default`: None

### Testing

Currently testing is based on:

- **Miri** - to validate pointer arithmetic and catch undefined behavior.
- **Loom and Shuttle** - to test for race conditions and non-blocking invariants.
- **ASan** - to check for memory corruption.

<!-- cargo-rdme end -->
