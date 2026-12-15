// A fresh thread starts with a zeroed TLS slot. OS thread IDs can be recycled.
#include <stdatomic.h>
#include <stdint.h>

static _Thread_local int visited;
static atomic_int distinct_workers;

void VisitWorker(void) {
    if (!visited) {
        visited = 1;
        atomic_fetch_add_explicit(&distinct_workers, 1, memory_order_relaxed);
    }
}

int32_t WorkerCount(void) {
    return atomic_load_explicit(&distinct_workers, memory_order_relaxed);
}
