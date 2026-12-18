// Exercise a sweep at a known point and verify exact-size reuse without
// relying on the host malloc implementation to return a particular address.
#include "../../runtime/csxx.c"
#include <assert.h>

static void check_grouped_text(void) {
    int original = fegetround();
    assert(original >= 0);
    assert(fesetround(FE_UPWARD) == 0);
    Text *even = csxx_format_double(1000.125, 1, csxx_string("N2", 2));
    assert(fegetround() == FE_UPWARD);
    assert(even->bytes == 8 && even->units == 8 && !strcmp(even->data, "1,000.12"));
    csxx_gc_collect(NULL);
    assert(fesetround(FE_DOWNWARD) == 0);
    Text *negative = csxx_format_double(-2.5, 0, csxx_string("N0", 2));
    assert(fegetround() == FE_DOWNWARD);
    assert(negative->bytes == 2 && negative->units == 2 && !strcmp(negative->data, "-2"));
    assert(fesetround(original) == 0);
}

int main(void) {
    Frame *frame = calloc(1, sizeof(Frame) + sizeof(void *));
    assert(frame);
    frame->count = 1;
    Text *key = csxx_string("kept\0key", 8);
    frame->roots[0] = key;
    uint32_t hash = csxx_hash(key, 0);

    Array *old = text_array(4);
    const size_t size = old->object.size;
    const uint32_t id = old->object.identity;
    const uintptr_t address = (uintptr_t)old;
    for (int i = 0; i < old->length; ++i)
        *(Text **)csxx_at(old, i, sizeof(Text *)) = key;
    csxx_gc_collect(frame);
    assert(reuse.enabled == !stress);
    assert(reuse.retained == (stress ? 0 : size));

    // A fresh array must never inherit an old reference or identity.
    Array *fresh = text_array(4);
    assert(stress || (uintptr_t)fresh == address);
    assert(reuse.retained == 0 && fresh->object.identity != id);
    for (int i = 0; i < fresh->length; ++i)
        assert(!*(Text **)csxx_at(fresh, i, sizeof(Text *)));
    memset(fresh->data, 0xff, 4 * sizeof(Text *));
    csxx_gc_collect(frame);

    // Reuse the same number of bytes for a different object kind.
    Text *text = new_text((int64_t)(size - sizeof(Text) - 1));
    assert(stress || (uintptr_t)text == address);
    assert(text->object.kind == GC_STRING && text->object.identity == 0);
    for (int i = 0; i <= text->bytes; ++i) assert(text->data[i] == 0);

    // Text copy can skip clearing a recycled payload only when it writes
    // every byte and restores the sentinel even after an embedded NUL.
    const int32_t length = text->bytes;
    memset(text->data, 0xff, (size_t)length + 1);
    csxx_gc_collect(frame);
    char sample[MAX_REUSE];
    memset(sample, 'x', sizeof sample);
    sample[1] = '\0';
    Text *copy = csxx_string(sample, length);
    assert(stress || (uintptr_t)copy == address);
    assert(copy->object.kind == GC_STRING && !copy->object.identity);
    assert(copy->bytes == length && copy->units == length);
    assert(!memcmp(copy->data, sample, (size_t)length) && copy->data[length] == '\0');

    // Grow well beyond the cap, then keep just the original rooted key.
    for (size_t i = 0; i < 2 * min_interval / size; ++i) text_array(4);
    csxx_gc_collect(frame);
    assert(heap == &key->object && bytes == key->object.size);
    assert(reuse.retained <= min_interval);
    assert(stress ? !reuse.retained : reuse.retained > min_interval - size);
    assert(hash == csxx_hash(key, 0) && !memcmp(key->data, "kept\0key", 8));
    free(frame);
    csxx_gc_collect(NULL);
    check_grouped_text();
    csxx_gc_collect(NULL);
    assert(!heap && !bytes);
    return 0;
}
