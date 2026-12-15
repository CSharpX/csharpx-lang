// Appended after tasks.c. Blocking stdio is confined to dedicated threads.
// The task owns a private heap just as it would on a compute worker. Only the
// queue, completion notifications and global admission budget use pool_lock.
enum { MAX_FILE_WORKERS = 32, FILE_CHUNK = 16384 };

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

static Text *file_read(FILE *file, CancelToken *token) {
    Buffer buf = {0};
    char chunk[FILE_CHUNK];
    int too_large = 0;
    while (!token || !csxx_cancelled(token)) {
        size_t n = fread(chunk, 1, sizeof chunk, file);
        if (!n) break;
        if (n > INT32_MAX - buf.size) {
            too_large = 1;
            break;
        }
        append_bytes(&buf, chunk, n);
    }
    int failed = ferror(file);
    failed |= fclose(file) != 0;
    Text *text = NULL;
    if (failed || too_large) {
        runtime_fault(FAULT_IO, too_large ? "file too large" : "file read failed");
    } else if (!token || !csxx_cancelled(token)) {
        // Validate once after all chunks, including a split UTF-8 scalar.
        size_t bom = buf.size >= 3 && !memcmp(buf.data, "\xEF\xBB\xBF", 3) ? 3 : 0;
        text = decode_utf8(bom ? buf.data + bom : buf.data, (int64_t)(buf.size - bom), 0);
        if (!text) runtime_fault(FAULT_IO, "invalid UTF-8 file contents");
    }
    free(buf.data);
    return text;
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
    const Text *contents = (const Text *)(uintptr_t)args[1];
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
            Text *text = file_read(file, token);
            result = args[5] ? (void *)file_lines(text, token) : (void *)text;
        }
        else file_write(file, contents, token);
    }
    // The worker cannot interrupt a blocking system call. Always close the
    // stream before publishing a cancellation, success or failure.
    if (!csxx_pending && token && csxx_cancelled(token)) file_cancel(args[4]);
    return (uint64_t)(uintptr_t)result;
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
        file_pool.head = job->next;
        if (!file_pool.head) file_pool.tail = NULL;
        job->next = NULL;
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

// Operations 0..2 read, write or append text. Operations 3..5 handle lines.
// Caller validates path and explicitly supplied tokens before admission.
void *csxx_file_async(int32_t op, void *path, void *contents, void *token, uint64_t cancelled_tag) {
    if (op < 0 || op > 5) FAIL("invalid file operation");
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
    int lines = op >= 3;
    int action = op % 3;
    uint64_t args[] = {(uintptr_t)path, lines ? 0 : (uintptr_t)contents, (uintptr_t)token,
                       (uint64_t)"rwa"[action], cancelled_tag, (uint64_t)lines};
    Task *task = start_job(file_operation, 6, args, 3, 4, 0, action == 0, 1);
    if (!task) return NULL;
    Job *job = task->job;
    if (lines && action != 0) snapshot_lines(job, contents);
    lock_pool();
    if (!file_pool.limit) {
        file_pool.limit = pool_setting("CSXX_FILE_WORKERS", 4, 1, MAX_FILE_WORKERS);
        init_condition(&file_pool.available);
    }
    if (file_pool.count < file_pool.limit && file_pool.count <= file_pool.outstanding &&
        !grow_file_pool() && !file_pool.count) {
        // No thread can accept the job. Release the slot and copied inputs
        // using the same disposal path as a collected handle.
        task->job = NULL;
        job->abandoned = 1;
        finish_job(job);
        unlock_pool();
        return NULL;
    }
    if (file_pool.tail) file_pool.tail->next = job;
    else file_pool.head = job;
    file_pool.tail = job;
    ++file_pool.outstanding;
    wake_one(&file_pool.available);
    unlock_pool();
    return task;
}
