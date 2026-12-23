// Off-GC native memory allocation (System.Runtime.InteropServices.NativeMemory)
// and 64-byte-aligned generational native buffers (System.Buffers.NativeBuffer<T>)
// with lock-free O(1) cross-task move semantics and deterministic disposal.

static int csxx_is_pow2_u64(uint64_t x) {
    return x != 0 && (x & (x - 1u)) == 0;
}

static size_t csxx_checked_native_bytes(uint64_t count, uint64_t size) {
    if (count == 0 || size == 0) return 0;
#if defined(__GNUC__) || defined(__clang__)
    size_t prod = 0;
    if ((uint64_t)count > (uint64_t)SIZE_MAX || (uint64_t)size > (uint64_t)SIZE_MAX ||
        __builtin_mul_overflow((size_t)count, (size_t)size, &prod) || prod > SIZE_MAX - 128u) {
        runtime_fault(FAULT_OVERFLOW, "native allocation size overflow");
        return (size_t)-1;
    }
    return prod;
#else
    if (count > (uint64_t)(SIZE_MAX - 128u) / size) {
        runtime_fault(FAULT_OVERFLOW, "native allocation size overflow");
        return (size_t)-1;
    }
    return (size_t)(count * size);
#endif
}

void *csxx_native_mem_alloc(uint64_t count, uint64_t size, int32_t zeroed) {
    size_t total = csxx_checked_native_bytes(count, size);
    if (total == (size_t)-1) return NULL;
    size_t actual = total == 0 ? 1u : total;
    void *mem = zeroed ? calloc(1u, actual) : malloc(actual);
    if (!mem) FAIL("out of memory");
    return mem;
}

void *csxx_native_mem_aligned_alloc(uint64_t byte_count, uint64_t alignment) {
    if (!csxx_is_pow2_u64(alignment) || alignment > (uint64_t)(SIZE_MAX / 2u)) {
        runtime_fault(FAULT_ARGUMENT, "NativeMemory.AlignedAlloc alignment must be a power of two");
        return NULL;
    }
    size_t total = csxx_checked_native_bytes(byte_count, 1u);
    if (total == (size_t)-1) return NULL;
    size_t actual = total == 0 ? 1u : total;
    size_t eff_align = (size_t)alignment < sizeof(void *) ? sizeof(void *) : (size_t)alignment;
#if defined(_WIN32)
    void *mem = _aligned_malloc(actual, eff_align);
    if (!mem) FAIL("out of memory");
    return mem;
#elif defined(__wasm__)
    size_t extra = eff_align + sizeof(void *);
    if (actual > SIZE_MAX - extra) {
        runtime_fault(FAULT_OVERFLOW, "native aligned allocation size overflow");
        return NULL;
    }
    void *raw = malloc(actual + extra);
    if (!raw) FAIL("out of memory");
    uintptr_t aligned = ((uintptr_t)raw + sizeof(void *) + (eff_align - 1u)) & ~(uintptr_t)(eff_align - 1u);
    ((void **)aligned)[-1] = raw;
    return (void *)aligned;
#else
    void *mem = NULL;
    int rc = posix_memalign(&mem, eff_align, actual);
    if (rc != 0 || !mem) FAIL("out of memory");
    return mem;
#endif
}

void csxx_native_mem_free(void *ptr) {
    if (ptr) free(ptr);
}

void csxx_native_mem_aligned_free(void *ptr) {
    if (!ptr) return;
#if defined(_WIN32)
    _aligned_free(ptr);
#elif defined(__wasm__)
    void *raw = ((void **)ptr)[-1];
    free(raw);
#else
    free(ptr);
#endif
}

void csxx_native_mem_clear(void *ptr, uint64_t byte_count) {
    if (byte_count == 0) return;
    if (!ptr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null pointer in NativeMemory.Clear");
        return;
    }
    size_t n = csxx_checked_native_bytes(byte_count, 1u);
    if (n == (size_t)-1) return;
    memset(ptr, 0, n);
}

void csxx_native_mem_fill(void *ptr, uint64_t byte_count, uint8_t value) {
    if (byte_count == 0) return;
    if (!ptr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null pointer in NativeMemory.Fill");
        return;
    }
    size_t n = csxx_checked_native_bytes(byte_count, 1u);
    if (n == (size_t)-1) return;
    memset(ptr, (int)value, n);
}

void csxx_native_mem_copy(const void *src, void *dst, uint64_t byte_count) {
    if (byte_count == 0) return;
    if (!src || !dst) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null pointer in NativeMemory.Copy");
        return;
    }
    size_t n = csxx_checked_native_bytes(byte_count, 1u);
    if (n == (size_t)-1) return;
    memmove(dst, src, n);
}

// Generational slot table for System.Buffers.NativeBuffer<T>.
// Odd active_gen = live owner; Move() atomically advances active_gen by +2;
// Dispose() atomically advances active_gen by +1 (to even = disposed), frees
// the 64-byte-aligned payload immediately, and returns the slot to the freelist.
// Chunks are never unmapped so stale handles after Move()/Dispose() trap with
// ObjectDisposedException cleanly without touching freed memory.
#define CSXX_NBUF_CHUNK_BITS 10u
#define CSXX_NBUF_CHUNK_SIZE (1u << CSXX_NBUF_CHUNK_BITS)
#define CSXX_NBUF_MAX_CHUNKS 4096u

typedef struct {
    uint64_t active_gen;
    void *raw_base;
    unsigned char *data;
    int32_t length;
    int32_t stride;
    uint32_t next_free;
    uint32_t pad;
} CsxxNativeBufSlot;

static struct {
    volatile char lock;
    uint32_t free_head;
    uint32_t next_id;
    CsxxNativeBufSlot *chunks[CSXX_NBUF_MAX_CHUNKS];
} csxx_nbuf_table;

static void csxx_nbuf_lock(void) {
    while (__atomic_test_and_set(&csxx_nbuf_table.lock, __ATOMIC_ACQUIRE)) {}
}

static void csxx_nbuf_unlock(void) {
    __atomic_clear(&csxx_nbuf_table.lock, __ATOMIC_RELEASE);
}

static CsxxNativeBufSlot *csxx_nbuf_lookup_live(int64_t handle, int64_t gen) {
    if (handle <= 0 || gen <= 0 || ((uint64_t)gen & 1u) == 0u) return NULL;
    uint64_t id = (uint64_t)handle;
    uint64_t chunk_idx = id >> CSXX_NBUF_CHUNK_BITS;
    if (chunk_idx >= CSXX_NBUF_MAX_CHUNKS) return NULL;
    CsxxNativeBufSlot *chunk = __atomic_load_n(&csxx_nbuf_table.chunks[chunk_idx], __ATOMIC_ACQUIRE);
    if (!chunk) return NULL;
    CsxxNativeBufSlot *slot = &chunk[id & (CSXX_NBUF_CHUNK_SIZE - 1u)];
    if (__atomic_load_n(&slot->active_gen, __ATOMIC_ACQUIRE) != (uint64_t)gen) return NULL;
    return slot;
}

int64_t csxx_native_buf_alloc(int32_t length, int32_t stride, int32_t zeroed, int64_t *out_gen) {
    *out_gen = 0;
    if (length < 0) {
        runtime_fault(FAULT_RANGE, "negative NativeBuffer length");
        return 0;
    }
    size_t payload = csxx_checked_native_bytes((uint64_t)(uint32_t)length, (uint64_t)(uint32_t)stride);
    if (payload == (size_t)-1) return 0;
    size_t alloc_bytes = (payload == 0 ? 1u : payload) + 64u;
    void *raw = zeroed ? calloc(1u, alloc_bytes) : malloc(alloc_bytes);
    if (!raw) FAIL("out of memory");
    uintptr_t aligned = ((uintptr_t)raw + 63u) & ~(uintptr_t)63u;

    csxx_nbuf_lock();
    if (csxx_nbuf_table.next_id == 0) {
        csxx_nbuf_table.next_id = 1u; // Reserve slot 0 for default(NativeBuffer<T>).
    }
    uint32_t id = csxx_nbuf_table.free_head;
    CsxxNativeBufSlot *slot = NULL;
    if (id != 0) {
        slot = &csxx_nbuf_table.chunks[id >> CSXX_NBUF_CHUNK_BITS][id & (CSXX_NBUF_CHUNK_SIZE - 1u)];
        csxx_nbuf_table.free_head = slot->next_free;
    } else {
        id = csxx_nbuf_table.next_id;
        uint32_t chunk_idx = id >> CSXX_NBUF_CHUNK_BITS;
        if (chunk_idx >= CSXX_NBUF_MAX_CHUNKS) {
            csxx_nbuf_unlock();
            free(raw);
            FAIL("NativeBuffer handle table capacity exceeded");
            return 0;
        }
        CsxxNativeBufSlot *chunk = csxx_nbuf_table.chunks[chunk_idx];
        if (!chunk) {
            chunk = calloc(CSXX_NBUF_CHUNK_SIZE, sizeof(CsxxNativeBufSlot));
            if (!chunk) {
                csxx_nbuf_unlock();
                free(raw);
                FAIL("out of memory");
                return 0;
            }
            __atomic_store_n(&csxx_nbuf_table.chunks[chunk_idx], chunk, __ATOMIC_RELEASE);
        }
        csxx_nbuf_table.next_id = id + 1u;
        slot = &chunk[id & (CSXX_NBUF_CHUNK_SIZE - 1u)];
    }
    uint64_t prev_gen = __atomic_load_n(&slot->active_gen, __ATOMIC_RELAXED);
    uint64_t live_gen = (prev_gen + 1u) | 1u;
    slot->raw_base = raw;
    slot->data = (unsigned char *)aligned;
    slot->length = length;
    slot->stride = stride;
    slot->next_free = 0;
    __atomic_store_n(&slot->active_gen, live_gen, __ATOMIC_RELEASE);
    csxx_nbuf_unlock();

    *out_gen = (int64_t)live_gen;
    return (int64_t)id;
}

int64_t csxx_native_buf_adopt_external(void *ptr, int32_t length, int64_t *out_gen) {
    *out_gen = 0;
    if (length < 0) length = 0;
    csxx_nbuf_lock();
    if (csxx_nbuf_table.next_id == 0) {
        csxx_nbuf_table.next_id = 1u;
    }
    uint32_t id = csxx_nbuf_table.free_head;
    CsxxNativeBufSlot *slot = NULL;
    if (id != 0) {
        slot = &csxx_nbuf_table.chunks[id >> CSXX_NBUF_CHUNK_BITS][id & (CSXX_NBUF_CHUNK_SIZE - 1u)];
        csxx_nbuf_table.free_head = slot->next_free;
    } else {
        id = csxx_nbuf_table.next_id;
        uint32_t chunk_idx = id >> CSXX_NBUF_CHUNK_BITS;
        if (chunk_idx >= CSXX_NBUF_MAX_CHUNKS) {
            csxx_nbuf_unlock();
            FAIL("NativeBuffer handle table capacity exceeded");
            return 0;
        }
        CsxxNativeBufSlot *chunk = csxx_nbuf_table.chunks[chunk_idx];
        if (!chunk) {
            chunk = calloc(CSXX_NBUF_CHUNK_SIZE, sizeof(CsxxNativeBufSlot));
            if (!chunk) {
                csxx_nbuf_unlock();
                FAIL("out of memory");
                return 0;
            }
            __atomic_store_n(&csxx_nbuf_table.chunks[chunk_idx], chunk, __ATOMIC_RELEASE);
        }
        csxx_nbuf_table.next_id = id + 1u;
        slot = &chunk[id & (CSXX_NBUF_CHUNK_SIZE - 1u)];
    }
    uint64_t prev_gen = __atomic_load_n(&slot->active_gen, __ATOMIC_RELAXED);
    uint64_t live_gen = (prev_gen + 1u) | 1u;
    slot->raw_base = NULL; // External owner (e.g. MemoryMappedViewAccessor) unmaps memory.
    slot->data = (unsigned char *)ptr;
    slot->length = length;
    slot->stride = 1;
    slot->next_free = 0;
    __atomic_store_n(&slot->active_gen, live_gen, __ATOMIC_RELEASE);
    csxx_nbuf_unlock();

    *out_gen = (int64_t)live_gen;
    return (int64_t)id;
}

int32_t csxx_native_buf_is_disposed(int64_t handle, int64_t gen) {
    return csxx_nbuf_lookup_live(handle, gen) == NULL ? 1 : 0;
}

int32_t csxx_native_buf_length(int64_t handle, int64_t gen) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has been moved or disposed");
        return 0;
    }
    return slot->length;
}

void *csxx_native_buf_slot(int64_t handle, int64_t gen, int32_t index) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has been moved or disposed");
        return NULL;
    }
    if ((uint32_t)index >= (uint32_t)slot->length) {
        runtime_fault(FAULT_INDEX, "NativeBuffer index out of bounds");
        return NULL;
    }
    return slot->data + (size_t)(uint32_t)index * (size_t)(uint32_t)slot->stride;
}

void *csxx_native_buf_ptr(int64_t handle, int64_t gen) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has been moved or disposed");
        return NULL;
    }
    return slot->data;
}

void csxx_native_buf_clear(int64_t handle, int64_t gen) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has been moved or disposed");
        return;
    }
    size_t bytes = (size_t)(uint32_t)slot->length * (size_t)(uint32_t)slot->stride;
    if (bytes) memset(slot->data, 0, bytes);
}

void csxx_native_buf_fill1(int64_t handle, int64_t gen, uint8_t value) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has been moved or disposed");
        return;
    }
    size_t bytes = (size_t)(uint32_t)slot->length;
    if (bytes) memset(slot->data, (int)value, bytes);
}

void *csxx_native_buf_view(int64_t handle, int64_t gen, int32_t start, int32_t len_mode, int32_t *out_count) {
    *out_count = 0;
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has been moved or disposed");
        return NULL;
    }
    int32_t total = slot->length;
    if (len_mode == -1) {
        *out_count = total;
        return slot->data;
    }
    if (start < 0 || start > total) {
        runtime_fault(FAULT_RANGE, "NativeBuffer slice start out of range");
        return NULL;
    }
    int32_t count = len_mode == -2 ? (total - start) : len_mode;
    if (count < 0 || count > total - start) {
        runtime_fault(FAULT_RANGE, "NativeBuffer slice length out of range");
        return NULL;
    }
    *out_count = count;
    return slot->data + (size_t)(uint32_t)start * (size_t)(uint32_t)slot->stride;
}

int64_t csxx_native_buf_move(int64_t handle, int64_t gen) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has already been moved or disposed");
        return 0;
    }
    uint64_t expected = (uint64_t)gen;
    uint64_t next = expected + 2u;
    if (!__atomic_compare_exchange_n(
            &slot->active_gen, &expected, next, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        runtime_fault(FAULT_DISPOSED, "NativeBuffer has already been moved or disposed");
        return 0;
    }
    return (int64_t)next;
}

void csxx_native_buf_dispose(int64_t handle, int64_t gen) {
    CsxxNativeBufSlot *slot = csxx_nbuf_lookup_live(handle, gen);
    if (!slot) return;
    uint64_t expected = (uint64_t)gen;
    uint64_t dead = expected + 1u;
    if (!__atomic_compare_exchange_n(
            &slot->active_gen, &expected, dead, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        return;
    }
    void *raw = slot->raw_base;
    slot->raw_base = NULL;
    slot->data = NULL;
    slot->length = 0;
    free(raw);

    csxx_nbuf_lock();
    slot->next_free = csxx_nbuf_table.free_head;
    csxx_nbuf_table.free_head = (uint32_t)handle;
    csxx_nbuf_unlock();
}
