// Exercise generated CANN bindings with two selected logical devices.
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static int device, fills, releases;
struct slot { void *ptr; size_t bytes; };
static struct slot slots[2][4];

static struct slot *find(void *p) {
    for (int i=0; i<4; i++) if (slots[device][i].ptr == p) return &slots[device][i];
    assert(!"wrong device, stale allocation or duplicate reserve");
    return NULL;
}

int aclrtSetDevice(int id) { assert(id == 0 || id == 1); device = id; return 0; }
int aclrtGetDevice(int *id) { *id = device; return 0; }
int aclrtMalloc(void **out, size_t size, int policy) {
    assert((size == 4 || size == 256) && policy == 2);
    struct slot *s = find(NULL);
    *out = s->ptr = malloc(size);
    s->bytes = size;
    memset(*out, 127, size);
    return 0;
}
int aclrtMemset(void *p, size_t capacity, int value, size_t count) {
    assert(p && find(p)->bytes == count && count == capacity && !value);
    if (!fills++) return 933;
    memset(p, value, count);
    return 0;
}
int aclrtFree(void *p) {
    assert(p);
    struct slot *s = find(p);
    if (!releases++) return 934;
    s->ptr = NULL;
    free(p);
    return 0;
}
int aclrtResetDevice(int id) {
    assert(device == id);
    for (int i=0; i<4; i++) assert(!slots[device][i].ptr);
    return 0;
}

int gpu_launch_Apply(int gx, int gy, int gz, int bx, int by, int bz, void *stream,
                     const int *input, int *scale, int *shift, int *output, int *runs) {
    assert(gx == 1 && gy == 1 && gz == 1 && bx == 64 && by == 1 && bz == 1 && !stream);
    assert(find(scale)->bytes == 256 && find(output)->bytes == 256 && scale != output);
    assert(find(shift)->bytes == 4 && find(runs)->bytes == 4 && runs != shift);
    assert(scale[63] == 7 && *shift == 10+device);
    output[63] = *input * scale[63] + *shift;
    ++*runs;
    return 0;
}
