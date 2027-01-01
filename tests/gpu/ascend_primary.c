// No device is current on the caller until a test explicitly selects it.
// Enforce independent thread selection and balanced runtime/device ownership.
#include <assert.h>
#include <stdint.h>
#include <pthread.h>

static _Thread_local int current = -1;
static pthread_t owner;
static int refs, selections[2], live[2], binds, fail, followup, warm_threads;
static int tokens[2];

int probe(int key, int arg) {
    if (key == 0) { owner = pthread_self(); return current; }
    if (key == 1) { if (fail) followup = arg; else fail = arg; return 0; }
    if (key == 2) return refs;
    if (key == 3) return selections[arg];
    if (key == 4) return live[arg];
    if (key == 5) return current;
    if (key == 6) return binds;
    if (key == 7) return warm_threads;
    assert(0);
    return -1;
}
static int failure(int code) {
    if (fail != code) return 0;
    fail = followup;
    followup = 0;
    return code;
}
int aclInit(void *cfg) {
    assert(!cfg);
    if (failure(401)) return 401;
    return refs++ ? 100002 : 0;
}
int aclFinalizeReference(void *out) {
    assert(!out && refs > 0);
    if (failure(402)) return 402;
    --refs;
    return 0;
}
int aclrtGetDeviceCount(uint32_t *count) {
    assert(refs > 0);
    if (failure(403)) return 403;
    *count = 2;
    return 0;
}
int aclrtGetDevice(int *id) {
    if (current < 0) return 107002;
    *id = current;
    return 0;
}
int aclrtSetDevice(int id) {
    assert(id >= 0 && id < 2 && refs > 0);
    if (!pthread_equal(owner,pthread_self())) {
        assert(current == -1);
        ++warm_threads;
    }
    if (failure(404)) return 404;
    ++selections[id];
    ++live[id];
    current = id;
    return 0;
}
int aclrtGetCurrentContext(void **context) {
    assert(current >= 0 && live[current] > 0);
    if (failure(405)) return 405;
    *context = &tokens[current];
    return 0;
}
int aclrtSetCurrentContext(void *ctx) {
    int id = ctx == &tokens[0] ? 0 : 1;
    assert(ctx == &tokens[id] && live[id] > 0 && refs > 0);
    if (failure(406)) return 406;
    current = id;
    ++binds;
    return 0;
}
int aclrtResetDevice(int id) {
    assert(id >= 0 && id < 2 && live[id] > 0 && refs > 0);
    if (failure(407)) return 407;
    if (!--live[id] && current == id) current = -1;
    return 0;
}
__attribute__((destructor)) static void check_balanced(void) {
    assert(!refs && !live[0] && !live[1] && !fail && !followup);
}
