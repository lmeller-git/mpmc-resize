# Benchmarks

## Tests

Refer to [Benchmark parameters](#benchmark-parameters).

## Running

To run all benchmarks:

```bash
cargo bench --all-features
```

## Results

### Setup

| | |
|---|---|
| CPU | AMD Ryzen 7 9800X3D, 8 cores / 16 threads (SMT on), 1 socket, max 5.27 GHz |
| Cache | L1d 384 KiB (8x48), L2 8 MiB (8x1), L3 96 MiB (shared, 3D V-Cache) |
| RAM | 60 GiB |
| OS / kernel | Linux 6.18.66-2-cachyos-lts (CachyOS), x86_64 |
| CPU governor | `performance` |
| rustc / cargo | 1.99.1 (2026-10-13), LLVM 23.1.1 / cargo 1.99.1 |
| Crate version | mpmc-resize 0.1.5, criterion 0.8 |
| Command | `cargo bench --all-features` |
| Criterion | defaults: 100 samples, 3 s warm-up, 5 s target time |


> [!NOTE]
> This is a local work machine, so the benchmarks did not run in an isolated environment.
> It is further expected that performance varies across different targets, as it depends strongly on things like cache size.

### Benchmark parameters

- Items per run: **50,000** for steady-state overhead, **100,000** for active resizing, **20,000** per iteration for the reordering analysis.
- Threads: steady-state = 1 producer + 1 consumer; active resizing = 1 producer + 1 consumer + 1 resizer thread; reordering = 1 producer + 1 consumer + 1 resizer thread. All threads are spawned per bench iteration.
- Queue capacity:
  - Steady-state: **65,536** for both queues (the queue never fills up).
  - Active resizing: starts at **512**. The resizable queue is doubled whenever it is observed full, up to **32,768**. The `ArrayQueue` stays at 512 and its helper thread only polls `is_full()`.
  - Reordering: starts at **64**; the resizer calls `resize(cap)` in a loop, growing the capacity by **16** each call, until the consumer is done.
- Item type: `usize`. Steady-state and active resizing report throughput in elements per second.
- Producers and consumers busy-spin (`spin_loop`) on full/empty queues. The resizer threads call `yield_now` between iterations.
- Reordering: the consumer records the pop order in a `crossbeam::SegQueue`. Afterwards, an element counts as reordered if it is smaller than the highest value seen so far, and `k` is the largest such gap. The reported time is the sum of the per-iteration durations.
- Baseline: `crossbeam_queue::ArrayQueue`. `Resizable` wraps the same type.

### Steady-state overhead

Cost of the resizable queue when no resize is happening, compared to a plain fixed-size array queue.

| Benchmark | Time (low / median / high) | Throughput (median) |
|---|---|---|
| `raw_array_queue` | 243.95 µs / **244.07 µs** / 244.20 µs | 204.86 Melem/s |
| `resizable_array_queue` | 654.08 µs / **655.92 µs** / 658.01 µs | 76.23 Melem/s |

The resizable queue runs at about 37 % of the raw queue's throughput (~2.7x the time) in steady state.

### Active resizing

Throughput when the resizable queue is actively resized during the run, compared to a fixed-size `ArrayQueue` that never resizes.

| Benchmark | Time (low / median / high) | Throughput (median) |
|---|---|---|
| `arrayqueue_no_resize` | 2.5224 ms / **2.5620 ms** / 2.6016 ms | 39.03 Melem/s |
| `resizable_with_active_resizes` | 2.0742 ms / **2.0773 ms** / 2.0805 ms | 48.14 Melem/s |

### Reordering analysis (k-FIFO)

Empirical measurement of how far elements are reordered relative to strict FIFO order.

| Metric | Value |
|---|---|
| Total elements processed | 365,820,000 |
| Reordered element events | 1 |
| Reorder rate | 0.0000 % |
| Max displacement rank (k) | 1 |

Benchmark time: 44.626 ms / **45.612 ms** / 46.947 ms

