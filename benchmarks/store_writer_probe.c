// Linked only into a private, POST-only StoreApi diagnostic build.
#include <csxx.h>
#include <stdatomic.h>
#include <stdio.h>

enum { CAPACITY = 8192, MAX_WRITES = 250000 + 128 };
static int64_t batches[CAPACITY][16];
static int64_t batch_count;
static int64_t receipts[MAX_WRITES][6];
static _Atomic int receipt_count;

// ProcessAsync has one logical owner, even when it resumes on another worker.
void WriterObserveBatch(int64_t first_id, int32_t ready, int32_t limit, int32_t count,
                        int32_t reason, int32_t timer, int64_t first, int64_t wait_start,
                        int64_t wait_end, int64_t begin, int64_t sql, int64_t commit,
                        int64_t committed, int64_t replies, int64_t finished) {
    int64_t *row = batches[batch_count % CAPACITY];
    row[0] = ++batch_count;
    row[1] = first_id;
    row[2] = ready;
    row[3] = limit;
    row[4] = count;
    row[5] = reason;
    row[6] = timer;
    row[7] = first;
    row[8] = wait_start;
    row[9] = wait_end;
    row[10] = begin;
    row[11] = sql;
    row[12] = commit;
    row[13] = committed;
    row[14] = replies;
    row[15] = finished;
}

// Concurrent request handlers reserve disjoint slots only after receiving a
// reply. Neither a database transaction nor the admission permit is held.
void WriterObserveReceipt(int64_t id, int64_t entered, int64_t permit, int64_t acquired,
                          int64_t queued, int64_t received) {
    int slot = atomic_fetch_add_explicit(&receipt_count, 1, memory_order_relaxed);
    if (slot >= MAX_WRITES) return;
    int64_t *row = receipts[slot];
    row[0] = id;
    row[1] = entered;
    row[2] = permit;
    row[3] = acquired;
    row[4] = queued;
    row[5] = received;
}

// The server has drained all requests and awaited both database tasks. The
// temporary file is read locally on the same machine, then discarded.
int32_t WriterFinish(int64_t frequency) {
    int count = atomic_load_explicit(&receipt_count, memory_order_relaxed);
    if (count > MAX_WRITES) return 1;
    int64_t overwritten = batch_count > CAPACITY ? batch_count - CAPACITY : 0;
    int64_t header[] = {1, frequency, CAPACITY, batch_count, overwritten, count};
#ifdef _MSC_VER
    FILE *out = NULL;
    if (fopen_s(&out, "writer-probe.bin", "wb") != 0) return 1;
#else
    FILE *out = fopen("writer-probe.bin", "wb");
#endif
    if (!out) return 1;
    size_t head = (size_t)(overwritten % CAPACITY);
    size_t tail = batch_count < CAPACITY ? (size_t)batch_count : CAPACITY;
    int ok = fwrite(header, sizeof header, 1, out) == 1 &&
             fwrite(batches + head, sizeof batches[0], tail - head, out) == tail - head &&
             fwrite(batches, sizeof batches[0], head, out) == head &&
             fwrite(receipts, sizeof receipts[0], (size_t)count, out) == (size_t)count;
    return fclose(out) != 0 || !ok;
}
