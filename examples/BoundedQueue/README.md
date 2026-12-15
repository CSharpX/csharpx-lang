# BoundedQueue

One task produces integers in increasing order while another consumes them
and sums the values. The [collection](../../docs/bounded-queue.md) holds at
most four pending items. Both tasks use a short asynchronous delay to retry
when the collection is full or empty. This keeps the example running even
with a single compute worker.

```sh
csxx run examples/BoundedQueue --release
```

```text
Processed 20 items, sum 210, capacity 4
```

Pass a count from 1 to 10,000 to change the workload.

```sh
csxx run examples/BoundedQueue --release -- 100
```

The producer marks the end of the input in a `finally` block. The consumer
checks `IsCompleted` to distinguish a temporary gap from the end of the
sequence. Both tasks finish before the `using` declaration releases the
collection. A failing consumer cancels the producer's pending retry so it
cannot wait forever for space. Timer resolution affects the retry latency.
