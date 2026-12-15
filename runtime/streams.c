// GC_STREAM owns exactly one native stream. The managed FileStream keeps
// its handle alive. No native operation retains a caller buffer.
typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    FILE *file;
    int64_t position;
    int direction;
} StreamHandle;

_Static_assert(offsetof(StreamHandle, class_tag) == offsetof(Instance, class_tag),
               "stream handle ABI mismatch");

#ifdef _WIN32
#define CSXX_SEEK _fseeki64
#define CSXX_TELL _ftelli64
#else
#define CSXX_SEEK fseeko
#define CSXX_TELL ftello
#endif

static int close_stream(StreamHandle *handle) {
    if (!handle || !handle->file) return 0;
    FILE *file = handle->file;
    handle->file = NULL;
    return fclose(file);
}

static void release_stream(Object *object) {
    // Collection cannot unwind through a pending exception. Explicit
    // disposal reports close errors while the caller can still handle them.
    close_stream((StreamHandle *)object);
}

void csxx_stream_close(void *value) {
    if (close_stream(value)) runtime_fault(FAULT_IO, "stream close failed");
}

void *csxx_stream_open(void *path, int32_t mode, uint64_t tag) {
    if ((uint32_t)mode > 2) {
        runtime_fault(FAULT_RANGE, "invalid stream mode");
        return NULL;
    }
    FILE *file = open_binary(path, "rwo"[mode], mode == 1);
    if (!file) return NULL;
    StreamHandle *handle = allocate(sizeof(StreamHandle), GC_STREAM);
    handle->class_tag = tag;
    handle->file = file;
    return handle;
}

int64_t csxx_stream_length(void *value) {
    StreamHandle *handle = value;
    int64_t length;
    if (CSXX_SEEK(handle->file, 0, SEEK_END) ||
        (length = CSXX_TELL(handle->file)) < 0 || CSXX_SEEK(handle->file, 0, SEEK_SET)) {
        close_stream(handle);
        runtime_fault(FAULT_IO, "file stream requires a seekable file");
        return 0;
    }
    return length;
}

static int stream_position(StreamHandle *handle, int64_t pos, int direction) {
    if (!handle || !handle->file) {
        runtime_fault(FAULT_IO, "stream closed");
        return 0;
    }
    // C update streams require a positioning call when changing direction.
    // Avoid seeking on consecutive chunks in the same direction.
    if (handle->position != pos || (handle->direction && handle->direction != direction)) {
        if (CSXX_SEEK(handle->file, pos, SEEK_SET)) {
            runtime_fault(FAULT_IO, "stream seek failed");
            return 0;
        }
        handle->position = pos;
    }
    handle->direction = direction;
    return 1;
}

void csxx_stream_flush(void *value) {
    StreamHandle *handle = value;
    if (handle->direction == 2 && fflush(handle->file))
        runtime_fault(FAULT_IO, "stream flush failed");
}

static int byte_range(Array *array, int32_t offset, int32_t count) {
    if (!array || offset < 0 || count < 0 || offset > array->length - count) {
        runtime_fault(FAULT_ARGUMENT, "invalid byte buffer range");
        return 0;
    }
    return 1;
}

int32_t csxx_stream_read(void *value, Array *array, int32_t offset, int32_t count, int64_t pos) {
    StreamHandle *handle = value;
    if (!byte_range(array, offset, count) || !count || !stream_position(handle, pos, 1)) return 0;
    Array *dest = byte_storage(array);
    size_t n;
    if (bytes_shared(dest)) {
        unsigned char block[FILE_CHUNK];
        // A Stream.Read may legally return a short chunk.
        n = fread(block, 1, (size_t)count < sizeof block ? (size_t)count : sizeof block, handle->file);
        for (size_t i = 0; i < n; ++i)
            __atomic_store_n(dest->data + offset + i, block[i], __ATOMIC_RELAXED);
    } else {
        n = fread(dest->data + offset, 1, (size_t)count, handle->file);
    }
    if (ferror(handle->file)) {
        clearerr(handle->file);
        handle->position = -1;
        runtime_fault(FAULT_IO, "stream read failed");
        return 0;
    }
    if (feof(handle->file)) clearerr(handle->file);
    handle->position += (int64_t)n;
    return (int32_t)n;
}

void csxx_stream_write(void *value, Array *array, int32_t offset, int32_t count, int64_t pos) {
    StreamHandle *handle = value;
    if (!byte_range(array, offset, count) || !count || !stream_position(handle, pos, 2)) return;
    if (!write_bytes(handle->file, byte_storage(array), (size_t)offset, (size_t)count, NULL)) {
        clearerr(handle->file);
        handle->position = -1;
        runtime_fault(FAULT_IO, "stream write failed");
        return;
    }
    handle->position += count;
}

void csxx_copy_bytes(Array *source, int32_t start, Array *target, int32_t offset, int32_t count) {
    if (!byte_range(source, start, count) || !byte_range(target, offset, count) || !count) return;
    Array *src = byte_storage(source), *dst = byte_storage(target);
    if (!bytes_shared(src) && !bytes_shared(dst)) {
        memmove(dst->data + offset, src->data + start, (size_t)count);
        return;
    }
    // Preserve memmove semantics for overlapping slices of a shared array.
    int backwards = src == dst && offset > start;
    for (int32_t i = 0; i < count; ++i) {
        int32_t k = backwards ? count - i - 1 : i;
        unsigned char b = __atomic_load_n(src->data + start + k, __ATOMIC_RELAXED);
        __atomic_store_n(dst->data + offset + k, b, __ATOMIC_RELAXED);
    }
}
