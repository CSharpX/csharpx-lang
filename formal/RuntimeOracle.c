// Use the runtime's actual helpers. Inputs are deterministic snapshots
// of observations at a safe point or under the scheduler lock.
#define CSXX_TASKS 1
#include "../runtime/csxx.c"
#include "../runtime/tasks.c"
#include "../runtime/groups.c"
#include <inttypes.h>

_Static_assert(sizeof(size_t) == sizeof(uint64_t), "64-bit target required");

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
        } else return 2;
    }
    return feof(stdin) ? 0 : 2;
}
