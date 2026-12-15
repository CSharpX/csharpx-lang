# A bounded channel pipeline

Run from the checkout or the extracted SDK root.

```sh
csxx run examples/Channels --release
csxx run examples/Channels --release -- 25000
```

The default run prints `Processed 1000 items, sum 500500`. The optional
count must be between 1 and 1,000,000. Invalid input exits with status 2.

A producer writes integers to an eight-slot [channel](../../docs/channels.md).
It waits when the buffer fills. The consumer waits for a notification and
then drains available items, checking their order. Completion lets a reader
distinguish temporary emptiness from the end of the sequence. The consumer
cancels outstanding writes on exit and awaits the producer.

Try setting `CSXX_WORKERS=1` and `CSXX_GC_STRESS=1` to exercise the same
program with a single compute worker and frequent garbage collections.
