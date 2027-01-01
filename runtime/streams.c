// The owning heap and each outstanding file operation hold a reference.
// A worker touches the file state only, never the owner's collector links.
typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    atomic_size_t owners;
    FILE *file;
    int64_t position, append_start;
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
    StreamHandle *handle = (StreamHandle *)object;
    if (atomic_fetch_sub_explicit(&handle->owners, 1, memory_order_acq_rel) == 1) {
        close_stream(handle);
        free(handle);
    }
}

// Only scalar slots are shared across heaps. The owner's properties and
// the worker's cursor refer to the same retained backing allocation.
static int64_t *stream_cursor(Array *array) {
    if (!array || array->length != 3 || array->stride != sizeof(int64_t) || array->layout)
        FAIL("invalid stream cursor");
    return (int64_t *)array_storage(array)->data;
}

int32_t csxx_stream_busy(Array *array) {
    return __atomic_load_n(stream_cursor(array) + 2, __ATOMIC_ACQUIRE) != 0;
}

void *csxx_stream_slot(Array *array, int32_t field) {
    if ((uint32_t)field > 1) FAIL("invalid stream property");
    return csxx_stream_busy(array) ? NULL : stream_cursor(array) + field;
}

void csxx_stream_close(void *value) {
    if (close_stream(value)) runtime_fault(FAULT_IO, "stream close failed");
}

void *csxx_stream_open(void *path, int32_t mode, uint64_t tag) {
    if ((uint32_t)mode > 7) {
        runtime_fault(FAULT_RANGE, "invalid stream mode");
        return NULL;
    }
    // OpenRead, Create, OpenWrite, CreateNew, Open, OpenOrCreate, Truncate, Append.
    FILE *file = open_binary(path, "rwoxrpto"[mode], mode == 1 || mode >= 3);
    if (!file) return NULL;
    StreamHandle *handle = allocate(sizeof(StreamHandle), GC_STREAM);
    atomic_init(&handle->owners, 1);
    handle->class_tag = tag;
    handle->file = file;
    if (mode == 7) handle->append_start = -1;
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
    if (handle->append_start < 0) handle->append_start = length;
    return length;
}

static int stream_position(StreamHandle *handle, int64_t pos, int direction) {
    if (!handle || !handle->file) {
        runtime_fault(FAULT_IO, "stream closed");
        return 0;
    }
    if (pos < handle->append_start) {
        runtime_fault(FAULT_IO, "cannot seek before the initial end of an append stream");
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

// FileStream has already drained any pending C writes. A durable flush
// must still reach the descriptor after Flush(false) or a switch to reads.
void csxx_stream_sync(void *value) {
    StreamHandle *handle = value;
#ifdef _WIN32
    int fd = _fileno(handle->file);
    int failed = fd < 0 || _commit(fd);
#else
    int fd = fileno(handle->file);
    int failed;
    do {
        failed = fd < 0 || fsync(fd);
    } while (fd >= 0 && failed && errno == EINTR);
#endif
    if (failed) runtime_fault(FAULT_IO, "file synchronization failed");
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
    // Keep rank-one owners for range validation. Their physical storage
    // may be a rectangular array with a separate vector header.
    csxx_span_move(source, src->data + start, target, dst->data + offset, count);
}

void csxx_stream_lock(void *value, int64_t pos, int64_t len, int32_t unlock) {
    StreamHandle *handle = value;
    if (!handle || !handle->file) {
        runtime_fault(FAULT_IO, "stream closed");
        return;
    }
    if (pos < 0 || len < 0) {
        runtime_fault(FAULT_RANGE, "negative file lock offset or length");
        return;
    }
#ifdef _WIN32
    intptr_t osfh = _get_osfhandle(_fileno(handle->file));
    if (osfh == -1) {
        runtime_fault(FAULT_IO, "invalid file stream handle");
        return;
    }
    OVERLAPPED ov;
    ZeroMemory(&ov, sizeof ov);
    ov.Offset = (DWORD)((uint64_t)pos & 0xFFFFFFFFu);
    ov.OffsetHigh = (DWORD)((uint64_t)pos >> 32);
    DWORD len_lo = (DWORD)((uint64_t)len & 0xFFFFFFFFu);
    DWORD len_hi = (DWORD)((uint64_t)len >> 32);
    BOOL ok = unlock
        ? UnlockFileEx((HANDLE)osfh, 0, len_lo, len_hi, &ov)
        : LockFileEx((HANDLE)osfh, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, len_lo, len_hi, &ov);
    if (!ok) {
        runtime_fault(FAULT_IO, unlock ? "cannot unlock file region" : "cannot lock file region");
    }
#elif defined(__wasm__)
    (void)unlock;
    runtime_fault(FAULT_IO, "file locking is unsupported on WebAssembly");
#else
    int fd = fileno(handle->file);
    if (fd < 0) {
        runtime_fault(FAULT_IO, "invalid file descriptor");
        return;
    }
    struct flock fl;
    memset(&fl, 0, sizeof fl);
    fl.l_type = unlock ? F_UNLCK : F_WRLCK;
    fl.l_whence = SEEK_SET;
    fl.l_start = (off_t)pos;
    fl.l_len = (off_t)len;
    int rc = fcntl(fd, F_SETLK, &fl);
    if (rc < 0 && !unlock && errno == EBADF) {
        fl.l_type = F_RDLCK;
        rc = fcntl(fd, F_SETLK, &fl);
    }
    if (rc < 0) {
        runtime_fault(FAULT_IO, unlock ? "cannot unlock file region" : "cannot lock file region");
    }
#endif
}
