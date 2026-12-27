// Direct native task arguments, results and queue messages use the same
// (handle, generation) payload. Codes agree with llvm/library.rs.
enum { QUEUE_STRUCT = 3, QUEUE_NATIVE_BUFFER, QUEUE_NATIVE_ARENA };

static int native_payload(int kind) {
    return kind == QUEUE_NATIVE_BUFFER || kind == QUEUE_NATIVE_ARENA;
}

// The compiler boxes a fresh (handle, generation) pair for every send.
// Move before publishing so even a concurrent read never shares a live
// generation with a sender's local copy. A rejected send drops the pair.
static int take_native_input(uint64_t bits, int kind) {
    if (!bits || !native_payload(kind)) return 1;
#ifdef CSXX_NATIVE_TRANSFERS
    Instance *box = (Instance *)(uintptr_t)bits;
    int64_t pair[2];
    if (box->object.size < sizeof *box + sizeof pair) FAIL("invalid native transfer");
    memcpy(pair, box->data, sizeof pair);
    if (!pair[0] && !pair[1]) return 1;
    pair[1] = kind == QUEUE_NATIVE_BUFFER ? csxx_native_buf_move(pair[0], pair[1])
                                         : csxx_native_arena_move(pair[0], pair[1]);
    if (!pair[1]) return 0;
    memcpy(box->data, pair, sizeof pair);
    return 1;
#else
    FAIL("native transfer unavailable");
#endif
}

static void release_native_payload(int kind, const unsigned char *data) {
    if (!native_payload(kind)) return;
#ifdef CSXX_NATIVE_TRANSFERS
    int64_t pair[2];
    memcpy(pair, data, sizeof pair);
    if (kind == QUEUE_NATIVE_BUFFER) csxx_native_buf_dispose(pair[0], pair[1]);
    else csxx_native_arena_dispose(pair[0], pair[1]);
#else
    (void)data;
#endif
}

#if defined(CSXX_CHANNELS) || (defined(CSXX_NATIVE_TRANSFERS) && defined(CSXX_TASKS))
static void own_native_result(uint64_t result, int kind) {
    if (!result || !native_payload(kind)) return;
    Instance *box = (Instance *)(uintptr_t)result;
    box->object.kind = GC_NATIVE_TRANSFER;
    box->class_tag = (uint64_t)kind;
}
#endif
