// Appended after tasks.c. Blocking stdio is confined to dedicated threads.
// The task owns a private heap just as it would on a compute worker. Only the
// queue, completion notifications and global admission budget use pool_lock.
enum { MAX_FILE_WORKERS = 32 };

static struct {
    TaskThread threads[MAX_FILE_WORKERS];
    TaskCondition available;
    Job *head, *tail;
    int count, limit, outstanding;
} file_pool;

static void file_cancel(uint64_t tag) {
    static const char message[] = "The operation was canceled.";
    csxx_raise(tag, csxx_string(message, sizeof message - 1));
}

// Split on CR, LF or CRLF, omitting an extra element after a final terminator.
// The read has already removed a BOM and validated the full UTF-8 input.
static Array *file_lines(Text *text, CancelToken *token) {
    if (!text) return NULL;
    int32_t count = 0;
    for (int32_t i = 0; i < text->bytes; ++i) {
        char c = text->data[i];
        if (c == '\r' || (c == '\n' && (!i || text->data[i - 1] != '\r'))) ++count;
    }
    if (text->bytes && text->data[text->bytes - 1] != '\n' && text->data[text->bytes - 1] != '\r')
        ++count;
    Array *lines = text_array(count);
    Text **rows = (Text **)lines->data;
    int32_t start = 0;
    for (int32_t n = 0; n < count; ++n) {
        if (token && csxx_cancelled(token)) return NULL;
        int32_t end = start;
        while (end < text->bytes && text->data[end] != '\r' && text->data[end] != '\n') ++end;
        rows[n] = csxx_string(text->data + start, end - start);
        start = end;
        if (start < text->bytes && text->data[start] == '\r') ++start;
        if (start < text->bytes && text->data[start] == '\n') ++start;
    }
    return lines;
}

#ifdef _WIN32
static const char newline[] = "\r\n";
#else
static const char newline[] = "\n";
#endif

// Flatten the input once, directly into the new job's private heap. No
// references into the caller's mutable array survive this call.
static void snapshot_lines(Job *job, Array *array) {
    Text **rows = (Text **)array->data;
    size_t size = 0;
    for (int32_t i = 0; i < array->length; ++i) {
        size += sizeof newline - 1 + (rows[i] ? (size_t)rows[i]->bytes : 0);
        if (size > INT32_MAX) {
            job->args[3] = 0; // The worker reports an error without opening the file.
            return;
        }
    }
    Text *text = job_allocate(job, sizeof(Text) + size + 1, GC_STRING);
    char *dest = text->data;
    text->bytes = (int32_t)size;
    for (int32_t i = 0; i < array->length; ++i) {
        if (rows[i]) {
            memcpy(dest, rows[i]->data, (size_t)rows[i]->bytes);
            dest += rows[i]->bytes;
            text->units += rows[i]->units;
        }
        memcpy(dest, newline, sizeof newline - 1);
        dest += sizeof newline - 1;
        text->units += sizeof newline - 1;
    }
    job->args[1] = (uint64_t)(uintptr_t)text;
    job->peak = job->bytes;
    job->due |= job->bytes >= job->threshold;
}

static void file_write(FILE *file, const Text *text, CancelToken *token) {
    size_t remaining = text ? (size_t)text->bytes : 0;
    const char *data = text ? text->data : NULL;
    int failed = 0;
    while (remaining && (!token || !csxx_cancelled(token))) {
        size_t n = remaining < FILE_CHUNK ? remaining : FILE_CHUNK;
        if (fwrite(data, 1, n, file) != n) {
            failed = 1;
            break;
        }
        data += n;
        remaining -= n;
    }
    if (fclose(file) || failed) runtime_fault(FAULT_IO, "file write failed");
}

static uint64_t file_operation(const uint64_t *args) {
    const Text *path = (const Text *)(uintptr_t)args[0];
    void *contents = (void *)(uintptr_t)args[1];
    CancelToken *token = (CancelToken *)(uintptr_t)args[2];
    char mode = (char)args[3];
    void *result = NULL;
    if (!token || !csxx_cancelled(token)) {
        if (!mode) {
            runtime_fault(FAULT_IO, "line data too large");
            return 0;
        }
        FILE *file = open_file(path, mode);
        if (!file) return 0;
        if (mode == 'r') {
            result = read_contents(file, token, args[5] == 2);
            if (args[5] == 1) result = file_lines(result, token);
        } else if (args[5] == 2) {
            Array *data = contents;
            int ok = write_bytes(file, data, 0, (size_t)data->length, token);
            if (fclose(file) || !ok) runtime_fault(FAULT_IO, "file write failed");
        } else file_write(file, contents, token);
    }
    // The worker cannot interrupt a blocking system call. Always close the
    // stream before publishing a cancellation, success or failure.
    if (!csxx_pending && token && csxx_cancelled(token)) file_cancel(args[4]);
    return (uint64_t)(uintptr_t)result;
}

// Only the thread unlinking a queued request may dispatch it. File
// workers and cancellation take the same lock. Once a worker wins, the
// token flag is cooperative and no other thread may retire its leases.
static void unlink_file(Job *job) {
    if (job->file.prev) job->file.prev->next = job->next;
    else file_pool.head = job->next;
    if (job->next) job->next->file.prev = job->file.prev;
    else file_pool.tail = job->file.prev;
    if (job->file.token) {
        if (job->file.token_prev) job->file.token_prev->file.token_next = job->file.token_next;
        else job->file.token->files = job->file.token_next;
        if (job->file.token_next) job->file.token_next->file.token_prev = job->file.token_prev;
    }
    job->next = NULL;
    job->continuation = (Continuation){0};
}

static void cancel_queued_files(CancelState *state) {
    while (state->files) {
        Job *job = state->files;
        unlink_file(job);
        --file_pool.outstanding;
        if (job->profile) job->profile->canceled_in_queue = 1;
        // The token is irrevocably canceled. The ordinary entry now skips
        // the requested I/O, releases reservations and builds its exception
        // in the job's own heap. Preserve the global slot until finish_job.
        ready_job(job);
    }
}

#ifdef _WIN32
static unsigned __stdcall file_worker(void *context) {
#else
static void *file_worker(void *context) {
#endif
    (void)context;
    in_worker = 1;
    lock_pool();
    while (!pool.stopping) {
        if (!file_pool.head) {
            wait_for(&file_pool.available);
            continue;
        }
        Job *job = file_pool.head;
        unlink_file(job);
        unlock_pool();
        run_task(job);
        lock_pool();
        --file_pool.outstanding;
        finish_job(job);
    }
    unlock_pool();
    return 0;
}

// Called with pool_lock held. Busy threads plus queued jobs determine the
// desired size. A failed expansion leaves existing workers available.
static int grow_file_pool(void) {
    TaskThread *thread = &file_pool.threads[file_pool.count];
#ifdef _WIN32
    *thread = (HANDLE)_beginthreadex(NULL, 0, file_worker, NULL, 0, NULL);
    if (!*thread) return 0;
#else
    if (pthread_create(thread, NULL, file_worker, NULL)) return 0;
#endif
    ++file_pool.count;
    return 1;
}

static void shutdown_files(void) {
    // shutdown_tasks has drained pool.outstanding and set pool.stopping.
    if (!file_pool.limit) return;
    lock_pool();
    wake_all(&file_pool.available);
    unlock_pool();
    for (int i = 0; i < file_pool.count; ++i) {
        TaskThread thread = file_pool.threads[i];
#ifdef _WIN32
        if (WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0 || !CloseHandle(thread))
            FAIL("cannot join file worker");
#else
        if (pthread_join(thread, NULL)) FAIL("cannot join file worker");
#endif
    }
    drop_condition(&file_pool.available);
}

static Task *submit_file(Task *task, CancelToken *token, const char *kind) {
    Job *job = task->job;
    lock_pool();
    if (job->profile) {
        job->profile->io_kind = kind;
        job->profile->submitted_ns = profile_now();
    }
    // A cancellation can race the argument snapshot before queue insertion.
    if (token && csxx_cancelled(token)) {
        if (job->profile) job->profile->canceled_in_queue = 1;
        ready_job(job);
        unlock_pool();
        return task;
    }
    if (!file_pool.limit) {
        file_pool.limit = pool_setting("CSXX_FILE_WORKERS", 4, 1, MAX_FILE_WORKERS);
        init_condition(&file_pool.available);
    }
    if (file_pool.count < file_pool.limit && file_pool.count <= file_pool.outstanding &&
        !grow_file_pool() && !file_pool.count) {
        // No thread can accept the job. Release the slot and copied inputs
        // using the same disposal path as a collected handle.
        task->job = NULL;
        if (job->profile) job->profile->io_kind = NULL;
        job->abandoned = 1;
        finish_job(job);
        unlock_pool();
        return NULL;
    }
    if (token) {
        // The copied token in job->args retains this shared state.
        CancelState *state = token->state;
        job->file.token = state;
        job->file.token_next = state->files;
        if (state->files) state->files->file.token_prev = job;
        state->files = job;
    }
    job->file.prev = file_pool.tail;
    if (file_pool.tail) file_pool.tail->next = job;
    else file_pool.head = job;
    file_pool.tail = job;
    ++file_pool.outstanding;
    wake_one(&file_pool.available);
    unlock_pool();
    return task;
}

// The same queue accepts text (0..2), lines (3..5) and binary data (6..7).
// Caller validates path and explicitly supplied tokens before admission.
void *csxx_file_async(int32_t op, void *path, void *contents, void *token, uint64_t cancelled_tag) {
    if (op < 0 || op > 7) FAIL("invalid file operation");
    if (token && csxx_cancelled(token)) {
        // Like a joined task, this handle is immediately ready and owns its
        // cached exception. It needs no scheduler slot or retained arguments.
        Task *task = allocate(sizeof(Task), GC_TASK);
        void *saved = csxx_pending;
        file_cancel(cancelled_tag);
        task->error = csxx_pending;
        csxx_pending = saved;
        return task;
    }
    int kind = op / 3;
    int action = op % 3;
    uint64_t args[] = {(uintptr_t)path, kind ? 0 : (uintptr_t)contents, (uintptr_t)token,
                       (uint64_t)"rwa"[action], cancelled_tag, (uint64_t)kind};
    Task *task = start_job(file_operation, 6, args, 3, 4, 0, action == 0, 1);
    if (!task) return NULL;
    Job *job = task->job;
    if (kind == 1 && action != 0) snapshot_lines(job, contents);
    if (kind == 2 && action != 0) {
        // Copy mutable bytes before returning to the submitter. The worker
        // owns a normal array in its private heap, never a live user buffer.
        Array *src = byte_storage(contents);
        Array *copy = job_allocate(job, sizeof(Array) + (size_t)src->length, GC_ARRAY);
        copy->rank = 1;
        copy->stride = 1;
        copy->length = src->length;
        atomic_init(&copy->owners, 1);
        load_bytes(copy->data, src, 0, (size_t)src->length);
        job->args[1] = (uintptr_t)copy;
        job->peak = job->bytes;
        job->due |= job->bytes >= job->threshold;
    }
    static const char *const kinds[] = {
        "file.read_text", "file.write_text", "file.append_text", "file.read_lines",
        "file.write_lines", "file.append_lines", "file.read_bytes", "file.write_bytes"
    };
    return submit_file(task, token, kinds[op]);
}
