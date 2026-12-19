// Exercise collect_heap itself with one instance, a pointer vector and a
// strided array whose reference field begins at a nonzero byte offset.
#include "../runtime/csxx.c"

static unsigned survivor_mask(void) {
    unsigned live = 0;
    for (Object *o = heap; o; o = o->next) {
        if (o->marked) FAIL("sweep did not reset mark bits");
        unsigned bit = o->kind == GC_INSTANCE ? 1 :
            ((Array *)o)->stride == sizeof(void *) ? 2 : 4;
        if (live & bit) FAIL("duplicate object in survivor list");
        live |= bit;
    }
    return live;
}

int main(void) {
    const int64_t fields[] = {3, 0, sizeof(void *), 2 * sizeof(void *)};
    const int64_t pointer[] = {1, 0}, row[] = {1, sizeof(void *)};
    Frame *outer = calloc(1, sizeof(Frame) + sizeof(void *));
    Frame *inner = calloc(1, sizeof(Frame) + 2 * sizeof(void *));
    if (!outer || !inner) return 1;
    outer->count = 1;
    inner->parent = outer;
    inner->count = 2;
    unsigned edges, roots;
    while (scanf(" heap %u %u", &edges, &roots) == 2) {
        Instance *instance = csxx_object(3 * sizeof(void *), fields, 1);
        Array *vector = csxx_array(3, sizeof(void *), pointer);
        Array *rows = csxx_array(3, 2 * sizeof(void *), row);
        Object *nodes[] = {&instance->object, &vector->object, &rows->object};
        unsigned char *slots[] = {instance->data, vector->data, rows->data + sizeof(void *)};
        for (unsigned i = 0; i < 3; i++) {
            size_t stride = (i == 2 ? 2 : 1) * sizeof(void *);
            for (unsigned j = 0; j < 3; j++)
                if (edges & (1u << (3 * i + j)))
                    memcpy(slots[i] + j * stride, &nodes[j], sizeof(void *));
        }
        csxx_pending = (roots & 1) ? nodes[0] : NULL;
        inner->roots[0] = (roots & 4) ? nodes[2] : NULL;
        inner->roots[1] = csxx_pending;
        outer->roots[0] = (roots & 2) ? nodes[1] : NULL;
        csxx_gc_collect(inner);
        unsigned live = survivor_mask();
        csxx_gc_collect(inner);
        if (survivor_mask() != live) FAIL("unchanged roots lost live objects");
        printf("%u\n", live);
        csxx_pending = NULL;
        csxx_gc_collect(NULL);
        if (heap || pending || bytes) FAIL("empty roots retained objects");
    }
    free(inner);
    free(outer);
    return feof(stdin) ? 0 : 2;
}
