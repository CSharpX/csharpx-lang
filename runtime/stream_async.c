// Appended after files.c. A transfer owns file references and private array
// proxies until it publishes the updated cursors, even for an abandoned Task.
enum { STREAM_READ, STREAM_WRITE, STREAM_FLUSH, STREAM_COPY, STREAM_CLOSE };

typedef struct {
    StreamHandle *file;
    int64_t *cursor;
    Array *buffer;
    int64_t pos, length;
} TransferEnd;

static TransferEnd transfer_end(const uint64_t *args) {
    int64_t *cursor = stream_cursor((Array *)(uintptr_t)args[1]);
    Array *array = (Array *)(uintptr_t)args[2];
    return (TransferEnd){
        (StreamHandle *)(uintptr_t)args[0], cursor, array ? byte_storage(array) : NULL,
        __atomic_load_n(cursor, __ATOMIC_RELAXED),
        __atomic_load_n(cursor + 1, __ATOMIC_RELAXED)
    };
}

static void release_transfer(StreamHandle *file, int64_t *cursor) {
    if (file) release_stream(&file->object);
    __atomic_store_n(cursor + 2, 0, __ATOMIC_RELEASE);
}

static void finish_transfer(TransferEnd *end) {
    __atomic_store_n(end->cursor, end->pos, __ATOMIC_RELAXED);
    __atomic_store_n(end->cursor + 1, end->length, __ATOMIC_RELAXED);
    release_transfer(end->file, end->cursor);
}

// Copy one block without allocating a managed buffer or scheduling a pair
// of child jobs per block. Position advances only for bytes transferred.
static int transfer_copy(TransferEnd *from, TransferEnd *to, unsigned char *block, int limit) {
    if (from->pos < 0 || to->pos < 0 || from->pos > INT64_MAX - limit ||
        to->pos > INT64_MAX - limit) {
        runtime_fault(FAULT_RANGE, "invalid stream position");
        return 0;
    }
    size_t n = (size_t)limit;
    if (from->file) {
        if (!stream_position(from->file, from->pos, 1)) return 0;
        n = fread(block, 1, n, from->file->file);
        if (ferror(from->file->file)) {
            clearerr(from->file->file);
            from->file->position = -1;
            runtime_fault(FAULT_IO, "stream read failed");
            return 0;
        }
        if (feof(from->file->file)) clearerr(from->file->file);
        from->file->position += (int64_t)n;
    } else {
        if (from->pos >= from->length) return 0;
        if (from->length > from->buffer->length) FAIL("invalid memory stream length");
        if (from->length - from->pos < limit) n = (size_t)(from->length - from->pos);
        load_bytes(block, from->buffer, (size_t)from->pos, n);
    }
    if (!n) return 0;
    from->pos += (int64_t)n;
    if (to->file) {
        if (!stream_position(to->file, to->pos, 2)) return 0;
        if (fwrite(block, 1, n, to->file->file) != n) {
            clearerr(to->file->file);
            to->file->position = -1;
            runtime_fault(FAULT_IO, "stream write failed");
            return 0;
        }
        to->file->position += (int64_t)n;
    } else {
        // The owner reserved the destination before publishing the job.
        if (to->pos + (int64_t)n > to->buffer->length) {
            runtime_fault(FAULT_IO, "source grew during asynchronous copy");
            return 0;
        }
        for (size_t i = 0; i < n; ++i)
            __atomic_store_n(to->buffer->data + to->pos + i, block[i], __ATOMIC_RELAXED);
    }
    to->pos += (int64_t)n;
    if (to->pos > to->length) to->length = to->pos;
    return 1;
}

static uint64_t run_stream_transfer(const uint64_t *args) {
    int op = (int)args[0];
    TransferEnd source = transfer_end(args + 1);
    int32_t offset = (int32_t)args[7], count = (int32_t)args[8];
    CancelToken *token = (CancelToken *)(uintptr_t)args[9];
    int32_t done = 0;
    if (op == STREAM_COPY) {
        TransferEnd dest = transfer_end(args + 4);
        unsigned char block[FILE_CHUNK];
        int limit = count < FILE_CHUNK ? count : FILE_CHUNK;
        while (!file_cancelled(token) && transfer_copy(&source, &dest, block, limit)) {}
        finish_transfer(&dest);
    } else if (op == STREAM_CLOSE) {
        csxx_stream_close(source.file);
    } else if (op == STREAM_FLUSH) {
        if (!file_cancelled(token)) csxx_stream_flush(source.file);
    } else {
        while (done < count && !file_cancelled(token)) {
            int32_t n = count - done;
            if (n > FILE_CHUNK) n = FILE_CHUNK;
            if (op == STREAM_READ) {
                n = csxx_stream_read(source.file, source.buffer, offset + done, n, source.pos);
            } else {
                csxx_stream_write(source.file, source.buffer, offset + done, n, source.pos);
            }
            if (csxx_pending || !n) break;
            done += n;
            source.pos += n;
            if (op == STREAM_WRITE && source.pos > source.length) source.length = source.pos;
        }
    }
    finish_transfer(&source);
    if (!csxx_pending && file_cancelled(token)) file_cancel(args[10]);
    return (uint64_t)done;
}

void *csxx_stream_completed(int32_t result, void *token, uint64_t canceled_tag) {
    Task *task = allocate(sizeof(Task), GC_TASK);
    task->result = (uint64_t)result;
    if (file_cancelled(token)) {
        void *saved = csxx_pending;
        file_cancel(canceled_tag);
        task->error = csxx_pending;
        csxx_pending = saved;
    }
    return task;
}

// The caller is the only submitter for each stream. CheckIdle and the
// property guards exclude overlapping transfers and synchronous operations.
static void retain_transfer(StreamHandle *file, Array *cursor) {
    if (file) atomic_fetch_add_explicit(&file->owners, 1, memory_order_relaxed);
    __atomic_store_n(stream_cursor(cursor) + 2, 1, __ATOMIC_RELEASE);
}

void *csxx_stream_transfer(int32_t op, StreamHandle *file, Array *cursor, Array *bytes_in,
                           StreamHandle *target, Array *other, Array *bytes_out,
                           int32_t offset, int32_t count, void *token, uint64_t canceled_tag) {
    if (op < STREAM_READ || op > STREAM_CLOSE || (op != STREAM_COPY && !file))
        FAIL("invalid stream operation");
    if (file_cancelled(token)) return csxx_stream_completed(0, token, canceled_tag);
    uint64_t args[] = {(uint64_t)op, (uintptr_t)file, (uintptr_t)cursor, (uintptr_t)bytes_in,
                       (uintptr_t)target, (uintptr_t)other, (uintptr_t)bytes_out,
                       (uint64_t)offset, (uint64_t)count, (uintptr_t)token, canceled_tag};
    // Slots 2/3 and 5/6 are scalar arrays, and 9 is the cancellation token.
    Task *task = start_job(run_stream_transfer, 11, args, 0, 1u << 9,
                           (3u << 2) | (3u << 5), 0, 1);
    if (!task) return NULL;
    retain_transfer(file, cursor);
    if (other) retain_transfer(target, other);
    static const char *const kinds[] = {
        "stream.read", "stream.write", "stream.flush", "stream.copy", "stream.close"
    };
    if (submit_file(task, token, kinds[op])) return task;
    release_transfer(file, stream_cursor(cursor));
    if (other) release_transfer(target, stream_cursor(other));
    return NULL;
}
