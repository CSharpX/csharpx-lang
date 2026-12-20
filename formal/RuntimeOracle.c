// Use the runtime's actual helpers. Inputs are deterministic snapshots
// of observations at a safe point or under the scheduler lock.
#define CSXX_TASKS 1
#include "../runtime/csxx.c"
#include "../runtime/tasks.c"
#include "../runtime/groups.c"
#include <inttypes.h>

_Static_assert(sizeof(size_t) == sizeof(uint64_t), "64-bit target required");

static Array *shared_bytes(size_t n) {
    Array *owner = calloc(1, sizeof(Array) + n);
    if (!owner) FAIL("cannot allocate key");
    owner->length = (int32_t)n;
    owner->rank = 1;
    owner->stride = 1;
    atomic_init(&owner->owners, 2);
    return owner;
}

static uint64_t load_word(Array *owner, const unsigned char *data) {
    uint64_t value = csxx_read_u64le(NULL, data);
    if (value != csxx_read_u64le(owner, data)) FAIL("shared and private loads differ");
    return value;
}

static void slots(size_t a, size_t b, int x, int y) {
    Object sentinels[2] = {0};
    Job left = {.budget = a, .due = x & 1, .error = x & 2 ? &sentinels[0] : NULL};
    Job right = {.budget = b, .due = y & 1, .error = y & 2 ? &sentinels[1] : NULL};
    Job *order[] = {&left, &right, &left};
    size_t budgets[3];
    int flags[6];
    int32_t *due = csxx_due_slot();
    void **error = csxx_pending_slot();
    for (int i = 0; i < 3; ++i) {
        restore_heap(order[i]);
        if (*error && *error != &sentinels[i % 2]) FAIL("wrong task's exception");
        budgets[i] = gc_budget;
        flags[2*i] = *due;
        flags[2*i+1] = *error != NULL;
        detach_heap(order[i]);
        if (*due || *error || gc_budget || running_job) FAIL("task state still installed");
    }
    printf("%zu %zu %zu", budgets[0], budgets[1], budgets[2]);
    for (int i = 0; i < 6; ++i) printf(" %d", flags[i]);
    putchar('\n');
}

int main(void) {
    char op[16];
    while (scanf(" policy %15s", op) == 1) {
        if (!strcmp(op, "budget")) {
            size_t budget, live;
            uint64_t pause, target;
            if (scanf("%zu %" SCNu64 " %" SCNu64 " %zu", &budget, &pause, &target, &live) != 4)
                return 2;
            budget = tune_interval(budget, pause, target);
            printf("%zu %zu\n", budget, gc_threshold(live, budget));
        } else if (!strcmp(op, "start")) {
            int count, starting, limit, demand;
            if (scanf("%d %d %d %d", &count, &starting, &limit, &demand) != 4) return 2;
            printf("%d\n", can_expand(count, starting, limit, demand));
        } else if (!strcmp(op, "slots")) {
            size_t a, b;
            int x, y;
            if (scanf("%zu %zu %d %d", &a, &b, &x, &y) != 4) return 2;
            slots(a, b, x, y);
        } else if (!strcmp(op, "cache")) {
            size_t n, retained, limit;
            if (scanf("%zu %zu %zu", &n, &retained, &limit) != 3) return 2;
            printf("%zu %d\n", task_array_slot(n), task_array_fits(n, retained, limit));
        } else if (!strcmp(op, "cap")) {
            size_t budget, limit;
            uint64_t target;
            if (scanf("%zu %zu %" SCNu64, &budget, &limit, &target) != 3) return 2;
            printf("%zu\n", task_array_budget(budget, limit, target));
        } else if (!strcmp(op, "key")) {
            size_t n, pos, pad;
            if (scanf("%zu %zu %zu", &n, &pos, &pad) != 3 ||
                n < 8 || n > 16 || pos > n || pad > 7) return 2;
            // Exact ends make an over-read visible to address sanitizers.
            Array *left = shared_bytes(n + pad), *right = shared_bytes(n + 7 - pad);
            unsigned char *a = left->data + pad, *b = right->data + (7 - pad);
            for (size_t i = 0; i < n; ++i) a[i] = b[i] = (unsigned char)(73 * i + 13);
            if (pos < n) b[pos] ^= 128;
            int same = short_equal(a, b, n);
            int32_t len = (int32_t)n;
            if (same != csxx_byte_equal(NULL, a, len, NULL, b, len) ||
                same != csxx_byte_equal(left, a, len, right, b, len))
                FAIL("shared and private comparisons differ");
            printf("%d %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 "\n", same,
                   load_word(left, a), load_word(left, a + n - 8),
                   load_word(right, b), load_word(right, b + n - 8));
            free(left);
            free(right);
        } else return 2;
    }
    return feof(stdin) ? 0 : 2;
}
