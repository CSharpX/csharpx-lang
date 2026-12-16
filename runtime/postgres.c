// The libpq 5 ABI is loaded only by a program opening a PostgreSQL connection.
// Keep the library resident until process exit. No PGconn or PGresult is ever
// shared by concurrent commands, and no managed address enters the idle pool.
#ifndef _WIN32
#include <dlfcn.h>
#include <pthread.h>
static pthread_mutex_t pg_mutex = PTHREAD_MUTEX_INITIALIZER;
static void pg_lock(void) { pthread_mutex_lock(&pg_mutex); }
static void pg_unlock(void) { pthread_mutex_unlock(&pg_mutex); }
#else
static SRWLOCK pg_mutex = SRWLOCK_INIT;
static void pg_lock(void) { AcquireSRWLockExclusive(&pg_mutex); }
static void pg_unlock(void) { ReleaseSRWLockExclusive(&pg_mutex); }
#endif

typedef struct pg_conn PgConn;
typedef struct pg_result PgResult;
typedef struct pg_cancel_conn PgCancel;
typedef void (*PgNotice)(void *, const char *);

enum { PG_OK = 0, PG_COMMAND = 1, PG_ROWS = 2, PG_SINGLE = 9 };
enum { PG_IDLE = 0, PG_IN_TX = 2, PG_FAILED_TX = 3 };
enum { PG_EXECUTE, PG_SCALAR, PG_QUERY, PG_BEGIN, PG_COMMIT, PG_ROLLBACK, PG_OPEN, PG_CLOSE };
enum { PG_CONNECTED = 1, PG_BUSY = 2, PG_TRANSACTION = 4 };
enum { PG_MAX_POOL = 128, PG_MAX_CELLS = 65536, PG_BYTES = 8 * 1024 * 1024 };

// Scheduler hooks are defined after tasks.c in postgres_async.c.
static void pg_wake(void);
static void pg_wake_waiters(void);
static void pg_stop(void);
static void pg_join(void);

#define CSXX_PQ_API(F) \
    F(int, isthreadsafe, (void)) \
    F(PgConn *, connectdb, (const char *)) \
    F(PgConn *, connectStart, (const char *)) \
    F(int, connectPoll, (PgConn *)) \
    F(int, socket, (const PgConn *)) \
    F(int, setnonblocking, (PgConn *, int)) \
    F(int, sendQuery, (PgConn *, const char *)) \
    F(int, sendPrepare, (PgConn *, const char *, const char *, int, const unsigned int *)) \
    F(int, sendDescribePrepared, (PgConn *, const char *)) \
    F(int, flush, (PgConn *)) \
    F(int, consumeInput, (PgConn *)) \
    F(int, isBusy, (PgConn *)) \
    F(void, finish, (PgConn *)) \
    F(int, status, (const PgConn *)) \
    F(int, transactionStatus, (const PgConn *)) \
    F(PgNotice, setNoticeProcessor, (PgConn *, PgNotice, void *)) \
    F(const char *, parameterStatus, (const PgConn *, const char *)) \
    F(int, setClientEncoding, (PgConn *, const char *)) \
    F(PgResult *, exec, (PgConn *, const char *)) \
    F(PgResult *, prepare, (PgConn *, const char *, const char *, int, const unsigned int *)) \
    F(PgResult *, describePrepared, (PgConn *, const char *)) \
    F(int, sendQueryPrepared, (PgConn *, const char *, int, const char *const *, const int *, const int *, int)) \
    F(int, setSingleRowMode, (PgConn *)) \
    F(PgResult *, getResult, (PgConn *)) \
    F(int, resultStatus, (const PgResult *)) \
    F(char *, resultErrorField, (const PgResult *, int)) \
    F(int, nparams, (const PgResult *)) \
    F(int, nfields, (const PgResult *)) \
    F(int, getisnull, (const PgResult *, int, int)) \
    F(int, getlength, (const PgResult *, int, int)) \
    F(char *, getvalue, (const PgResult *, int, int)) \
    F(char *, cmdTuples, (PgResult *)) \
    F(char *, cmdStatus, (PgResult *)) \
    F(void, clear, (PgResult *))

#define CSXX_PQ_CANCEL_API(F) \
    F(PgCancel *, cancelCreate, (PgConn *)) \
    F(int, cancelStart, (PgCancel *)) \
    F(int, cancelPoll, (PgCancel *)) \
    F(int, cancelSocket, (const PgCancel *)) \
    F(void, cancelFinish, (PgCancel *))

#define PG_FIELD(ret, name, args) ret (*name) args;
static struct {
    CSXX_PQ_API(PG_FIELD)
    CSXX_PQ_CANCEL_API(PG_FIELD)
    int async_cancel;
} pq;
#undef PG_FIELD

// Called under pg_mutex. Only publish the table after every symbol resolves.
static int pg_load(void) {
    static int ready;
    if (ready) return 1;
#ifdef _WIN32
    const wchar_t *path = _wgetenv(L"CSXX_LIBPQ");
    if (!path || !path[0] || path[1] != L':' || (path[2] != L'\\' && path[2] != L'/')) return 0;
    HMODULE lib = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!lib) return 0;
#define PG_ADDR(name) FARPROC addr = GetProcAddress(lib, name)
#else
    const char *path = getenv("CSXX_LIBPQ");
    if (path && path[0] != '/') return 0;
#ifdef __APPLE__
    if (!path) path = "libpq.5.dylib";
#else
    if (!path) path = "libpq.so.5";
#endif
    void *lib = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!lib) return 0;
#define PG_ADDR(name) void *addr = dlsym(lib, name)
#endif
#define PG_LOAD(ret, name, args) { \
        PG_ADDR("PQ" #name); \
        if (!addr) goto invalid; \
        memcpy(&pq.name, &addr, sizeof addr); \
    }
    CSXX_PQ_API(PG_LOAD)
#undef PG_LOAD
    // PostgreSQL 17 introduced the nonblocking cancel protocol. Older
    // clients can still cancel locally by retiring the session.
    pq.async_cancel = 1;
#define PG_OPTIONAL(ret, name, args) { \
        PG_ADDR("PQ" #name); \
        if (!addr) pq.async_cancel = 0; \
        memcpy(&pq.name, &addr, sizeof addr); \
    }
    CSXX_PQ_CANCEL_API(PG_OPTIONAL)
#undef PG_OPTIONAL
#undef CSXX_PQ_CANCEL_API
#undef PG_ADDR
#undef CSXX_PQ_API
    if (!pq.isthreadsafe()) goto invalid;
    ready = 1;
    return 1;
invalid:
#ifdef _WIN32
    FreeLibrary(lib);
#else
    dlclose(lib);
#endif
    return 0;
}

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    PgConn *db;
    int pooled, broken;
    atomic_int owners, state;
} PostgresHandle;

_Static_assert(offsetof(PostgresHandle, db) == offsetof(Instance, data), "PostgreSQL handle ABI mismatch");

typedef struct {
    const char *message;
    char state[6];
} PgError;

typedef struct {
    int32_t *status; // Affected rows and an unusable-connection flag.
    Text **output;   // Scalar or diagnostic, then SQLSTATE on failure.
    PgError *native; // The reactor never allocates into a managed heap.
} PgCall;

static PgCall pg_call(Array *status, Array *output) {
    if (!status || status->length != 2 || status->stride != sizeof(int32_t) ||
        !output || output->length != 2 || output->stride != sizeof(Text *))
        FAIL("invalid PostgreSQL result slots");
    PgCall call = {(int32_t *)status->data, (Text **)output->data, NULL};
    call.status[0] = call.status[1] = 0;
    call.output[0] = call.output[1] = NULL;
    return call;
}

// A server diagnostic, DETAIL or NOTICE may include row data or connection
// information. Expose SQLSTATE and a stable message instead.
static void pg_ignore_notice(void *context, const char *message) {
    (void)context;
    (void)message;
}

static void pg_error(PgCall call, const char *state, const char *message) {
    if (call.native) {
        call.native->message = message;
        memcpy(call.native->state, state, 5);
        return;
    }
    call.output[0] = csxx_string(message, (int32_t)strlen(message));
    call.output[1] = csxx_string(state, 5);
}

static void pg_failure(PgCall call, PgResult *result) {
    const char *state = result ? pq.resultErrorField(result, 'C') : NULL;
    if (!state || strlen(state) != 5) {
        call.status[1] = 1;
        pg_error(call, "08006", "PostgreSQL communication failed.");
    } else {
        pg_error(call, state, "PostgreSQL rejected the statement.");
    }
}

// A single, explicitly configured pool per process. total includes openings,
// leased connections, connections being reset and idle sessions. All network
// calls occur outside the mutex. An exhausted pool rejects a borrower instead
// of parking a worker that another lease may need to finish.
static struct {
    int capacity, total, idle, clearing, waiting;
    char key[65536];
    PgConn *sessions[PG_MAX_POOL];
} pg_pool;

static void pg_release_slot(PgConn *db) {
    pg_lock();
    if (db) pg_pool.sessions[pg_pool.idle++] = db;
    else --pg_pool.total;
    int wake = pg_pool.waiting;
    if (!pg_pool.total && !pg_pool.clearing && !wake) {
        pg_pool.capacity = 0;
        memset(pg_pool.key, 0, sizeof pg_pool.key);
    }
    pg_unlock();
    if (wake) pg_wake_waiters();
}

static void pg_drop(PgConn *db, int pooled) {
    if (db) pq.finish(db);
    if (pooled) pg_release_slot(NULL);
}

int32_t csxx_postgres_clear_pool(void) {
    pg_lock();
    if (pg_pool.clearing || pg_pool.waiting || pg_pool.total != pg_pool.idle) {
        pg_unlock();
        return 0;
    }
    pg_pool.clearing = 1;
    pg_unlock();
    for (int i = 0; i < pg_pool.idle; ++i) pq.finish(pg_pool.sessions[i]);
    pg_lock();
    memset(&pg_pool, 0, sizeof pg_pool);
    pg_unlock();
    return 1;
}

static int pg_utf8(PgConn *db) {
    const char *encoding = pq.parameterStatus(db, "client_encoding");
    return encoding && !strcmp(encoding, "UTF8");
}

static int pg_validate_config(PgCall call, Text *config, int capacity) {
    if (!config || capacity < 0 || capacity > PG_MAX_POOL) FAIL("invalid PostgreSQL open");
    if (config->bytes >= (int32_t)sizeof pg_pool.key || memchr(config->data, 0, (size_t)config->bytes)) {
        pg_error(call, "22023", "Expected a connection string under 64 KiB with no NUL.");
        return 0;
    }
    return 1;
}

// Return 1 for a reservation, -1 for a queued asynchronous borrower,
// and zero for an error. The reactor presents queued borrowers in FIFO order.
static int pg_acquire(PgCall call, const char *config, int capacity, PgConn **session, int *waiting) {
    pg_lock();
    if (!pg_load()) {
        pg_unlock();
        pg_error(call, "08001", "Cannot load thread-safe libpq. Set CSXX_LIBPQ to its absolute path.");
        return 0;
    }
    if (capacity) {
        if (pg_pool.clearing || (pg_pool.capacity && (pg_pool.capacity != capacity ||
            strcmp(config, pg_pool.key)))) {
            pg_unlock();
            pg_error(call, "55000", "Clear the idle PostgreSQL pool before reconfiguring it.");
            return 0;
        }
        if ((!pg_pool.idle && pg_pool.total == capacity) ||
            (pg_pool.waiting && (!waiting || !*waiting))) {
            if (waiting && (*waiting || pg_pool.waiting < PG_MAX_POOL)) {
                if (!*waiting) ++pg_pool.waiting;
                *waiting = 1;
                pg_unlock();
                return -1;
            }
            pg_unlock();
            pg_error(call, "53300", "PostgreSQL connection pool exhausted.");
            return 0;
        }
        if (waiting && *waiting) {
            *waiting = 0;
            --pg_pool.waiting;
        }
        if (pg_pool.idle) {
            *session = pg_pool.sessions[--pg_pool.idle];
        } else {
            if (!pg_pool.capacity) {
                pg_pool.capacity = capacity;
                strcpy(pg_pool.key, config);
            }
            pg_pool.total++;
        }
    }
    pg_unlock();
    return 1;
}

void *csxx_postgres_new(uint64_t tag) {
    PostgresHandle *h = allocate(sizeof *h, GC_POSTGRES);
    h->class_tag = tag;
    atomic_init(&h->owners, 1);
    atomic_init(&h->state, 0);
    return h;
}

int32_t csxx_postgres_state(PostgresHandle *h) {
    return h ? atomic_load_explicit(&h->state, memory_order_acquire) : 0;
}

void *csxx_postgres_open(void *configuration, int32_t capacity, void *status, void *output, uint64_t tag) {
    PgCall call = pg_call(status, output);
    Text *config = configuration;
    PgConn *db = NULL;
    if (!pg_validate_config(call, config, capacity) ||
        !pg_acquire(call, config->data, capacity, &db, NULL)) return NULL;
    if (!db) {
        db = pq.connectdb(config->data);
        if (db) pq.setNoticeProcessor(db, pg_ignore_notice, NULL);
    }
    if (!db || pq.status(db) != PG_OK || (!pg_utf8(db) && pq.setClientEncoding(db, "UTF8") != 0)) {
        pg_drop(db, capacity);
        pg_error(call, "08001", "Could not open a UTF-8 PostgreSQL connection.");
        return NULL;
    }
    PostgresHandle *handle = csxx_postgres_new(tag);
    handle->db = db;
    handle->pooled = capacity;
    atomic_store(&handle->state, PG_CONNECTED);
    return handle;
}

// A forgotten lease is dropped, never handed directly to a new borrower.
static void postgres_discard(void *value) {
    PostgresHandle *h = value;
    if (atomic_fetch_sub_explicit(&h->owners, 1, memory_order_acq_rel) == 1) {
        if (h->db) pg_drop(h->db, h->pooled);
        free(h);
    }
}

static int pg_reset(PgConn *db, const char *sql) {
    PgResult *res = pq.exec(db, sql);
    if (!res) return 0;
    int ok = pq.resultStatus(res) == PG_COMMAND && pq.transactionStatus(db) == PG_IDLE;
    pq.clear(res);
    return ok;
}

void csxx_postgres_close(void *value) {
    PostgresHandle *h = value;
    if (!h || h->object.kind != GC_POSTGRES || !h->db) return;
    PgConn *db = h->db;
    h->db = NULL;
    atomic_store(&h->state, 0);
    if (!h->pooled || h->broken || pq.status(db) != PG_OK ||
        (pq.transactionStatus(db) != PG_IDLE && !pg_reset(db, "ROLLBACK")) ||
        !pg_reset(db, "DISCARD ALL")) {
        pg_drop(db, h->pooled);
        return;
    }
    pg_release_slot(db);
}

static void pg_control(PgCall call, PgConn *db, int mode) {
    const char *command = mode == PG_BEGIN ? "BEGIN" : mode == PG_COMMIT ? "COMMIT" : "ROLLBACK";
    PgResult *result = pq.exec(db, command);
    if (!result || pq.resultStatus(result) != PG_COMMAND) {
        pg_failure(call, result);
        // A failed deferred constraint may have aborted COMMIT. Retire this
        // lease rather than guessing whether another command would be safe.
        call.status[1] = 1;
    } else if (mode == PG_COMMIT && !strcmp(pq.cmdStatus(result), "ROLLBACK")) {
        // PostgreSQL returns command success for COMMIT of an aborted block.
        pg_error(call, "25P02", "PostgreSQL rolled back the failed transaction.");
    } else if (strcmp(pq.cmdStatus(result), command) ||
               pq.transactionStatus(db) != (mode == PG_BEGIN ? PG_IN_TX : PG_IDLE)) {
        pg_error(call, "25000", "Unexpected PostgreSQL transaction state.");
        call.status[1] = 1;
    }
    if (result) pq.clear(result);
}

// Require a regular leading keyword. Leave transaction boundaries exclusively
// to PostgresTransaction and exclude COPY, notifications and protocol changes.
static int pg_statement(const char *sql) {
    static const char *const supported[] = {
        "SELECT", "WITH", "VALUES", "TABLE", "INSERT", "UPDATE", "DELETE", "MERGE",
        "CREATE", "ALTER", "DROP", "TRUNCATE", "SHOW", "SET", "RESET", "EXPLAIN",
        "LOCK", "ANALYZE", "VACUUM", "REFRESH", "REINDEX", "COMMENT", "GRANT", "REVOKE"
    };
    while (*sql && isspace((unsigned char)*sql)) ++sql;
    char token[16];
    size_t n = 0;
    while (isalpha((unsigned char)sql[n])) {
        if (n + 1 >= sizeof token) return 0;
        token[n] = (char)toupper((unsigned char)sql[n]);
        ++n;
    }
    token[n] = 0;
    for (size_t i = 0; i < sizeof supported / sizeof *supported; ++i)
        if (!strcmp(token, supported[i])) return 1;
    return 0;
}

// Use the unnamed statement, replaced on the next preparation. Describe it
// before executing so a method/shape mismatch cannot commit a mutation.
static int pg_validate(PgCall call, Text *sql, Array *args) {
    if (sql->bytes > 1024 * 1024 || memchr(sql->data, 0, (size_t)sql->bytes) ||
        !pg_statement(sql->data)) {
        pg_error(call, "22023", "Expected one supported statement under 1 MiB starting with a keyword.");
        return 0;
    }
    if (args->length > 65535) {
        pg_error(call, "54000", "PostgreSQL supports at most 65535 parameters.");
        return 0;
    }
    int remaining = PG_BYTES;
    for (int i = 0; i < args->length; ++i) {
        Text *arg = ((Text **)args->data)[i];
        if (!arg) continue;
        if (arg->bytes > remaining || memchr(arg->data, 0, (size_t)arg->bytes)) {
            pg_error(call, "22023", "Expected at most 8 MiB of parameters without NUL.");
            return 0;
        }
        remaining -= arg->bytes;
    }
    return 1;
}

static void pg_described(PgCall call, PgResult *result, int count, int mode) {
    if (pq.nparams(result) != count)
        pg_error(call, "07001", "Incorrect PostgreSQL parameter count.");
    else if ((mode == PG_EXECUTE) != (pq.nfields(result) == 0))
        pg_error(call, "07005", "Use Execute for commands or ExecuteScalar and Query for rows.");
}

static int pg_prepare(PgCall call, PgConn *db, Text *sql, Array *args, int mode) {
    if (!pg_validate(call, sql, args)) return 0;
    PgResult *result = pq.prepare(db, "", sql->data, 0, NULL);
    if (result && pq.resultStatus(result) == PG_COMMAND) {
        pq.clear(result);
        result = pq.describePrepared(db, "");
    }
    if (!result || pq.resultStatus(result) != PG_COMMAND) {
        pg_failure(call, result);
    } else pg_described(call, result, args->length, mode);
    if (result) pq.clear(result);
    return !call.output[1];
}

typedef struct {
    Text **cells;
    int count, capacity, remaining;
} PgRows;

// Single-row mode bounds the aggregate result while receiving it. A single
// large field can still occupy libpq storage until its PGresult is cleared.
static int pg_row(PgCall call, PgRows *rows, PgResult *result) {
    int cols = pq.nfields(result);
    if (cols <= 0 || cols > PG_MAX_CELLS - rows->count) {
        pg_error(call, "54000", "PostgreSQL results exceed 65536 cells.");
        return 0;
    }
    if (rows->count + cols > rows->capacity) {
        int size = 2 * (rows->count + cols);
        if (size > PG_MAX_CELLS) size = PG_MAX_CELLS;
        Text **grown = realloc(rows->cells, (size_t)size * sizeof(Text *));
        if (!grown) {
            pg_error(call, "53200", "Cannot allocate PostgreSQL results.");
            return 0;
        }
        rows->cells = grown;
        rows->capacity = size;
    }
    for (int i = 0; i < cols; ++i) {
        Text **slot = &rows->cells[rows->count++];
        if (pq.getisnull(result, 0, i)) {
            *slot = NULL;
            continue;
        }
        int bytes = pq.getlength(result, 0, i);
        if (bytes < 0 || bytes > rows->remaining) {
            pg_error(call, "54000", "PostgreSQL results exceed 8 MiB.");
            return 0;
        }
        rows->remaining -= bytes;
        *slot = decode_utf8(pq.getvalue(result, 0, i), bytes, 0);
        if (!*slot) {
            pg_error(call, "22021", "Invalid PostgreSQL UTF-8 result.");
            return 0;
        }
    }
    return 1;
}

// libpq borrows the parameter pointers only for sendQueryPrepared. No
// compiler safepoint occurs while the native result vector holds GC values.
static Array *pg_execute(PgCall call, PgConn *db, Array *args, int mode) {
    const char **params = NULL;
    if (args->length) {
        params = malloc((size_t)args->length * sizeof *params);
        if (!params) {
            pg_error(call, "53200", "Cannot allocate PostgreSQL parameters.");
            return NULL;
        }
        for (int i = 0; i < args->length; ++i) {
            Text *arg = ((Text **)args->data)[i];
            params[i] = arg ? arg->data : NULL;
        }
    }
    int sent = pq.sendQueryPrepared(db, "", args->length, params, NULL, NULL, 0);
    free(params);
    if (!sent || !pq.setSingleRowMode(db)) {
        pg_failure(call, NULL);
        return NULL;
    }
    PgRows rows = {NULL, 0, 0, PG_BYTES};
    int done = 0, columns = 0;
    PgResult *result;
    while ((result = pq.getResult(db))) {
        int kind = pq.resultStatus(result);
        if (kind == PG_SINGLE) {
            if (!pg_row(call, &rows, result)) call.status[1] = 1;
        } else if (kind == PG_COMMAND && mode == PG_EXECUTE) {
            const char *value = pq.cmdTuples(result);
            uint64_t changed = strtoull(value, NULL, 10);
            if (changed > INT32_MAX) pg_error(call, "22003", "Affected rows overflow Int32.");
            else call.status[0] = (int32_t)changed;
            done = 1;
        } else if (kind == PG_ROWS && mode != PG_EXECUTE) {
            columns = pq.nfields(result);
            if (columns <= 0 || rows.count % columns) pg_failure(call, NULL);
            done = 1;
        } else {
            pg_failure(call, result);
        }
        pq.clear(result);
        // Dropping the connection also drops unread rows after a local limit.
        if (call.status[1]) break;
    }
    if (!call.output[1] && !done) pg_failure(call, NULL);
    Array *matrix = NULL;
    if (!call.output[1] && mode == PG_QUERY) {
        static const int64_t layout[] = {1, 0};
        matrix = csxx_matrix(rows.count / columns, columns, sizeof(Text *), layout);
        if (rows.count) memcpy(matrix->data, rows.cells, (size_t)rows.count * sizeof(Text *));
    } else if (!call.output[1] && mode == PG_SCALAR && rows.count) {
        call.output[0] = rows.cells[0];
    }
    free(rows.cells);
    return matrix;
}

void *csxx_postgres_run(void *value, void *command, void *parameters, int32_t mode,
                        void *status, void *output) {
    PostgresHandle *h = value;
    Text *sql = command;
    Array *args = parameters;
    if (!h || h->object.kind != GC_POSTGRES || !h->db || !sql || !args ||
        args->stride != sizeof(Text *) || mode < PG_EXECUTE || mode > PG_ROLLBACK)
        FAIL("invalid PostgreSQL command");
    PgCall call = pg_call(status, output);
    Array *matrix = NULL;
    if (mode >= PG_BEGIN) {
        pg_control(call, h->db, mode);
    } else if (pg_prepare(call, h->db, sql, args, mode)) {
        matrix = pg_execute(call, h->db, args, mode);
    }
    if (pq.status(h->db) != PG_OK || !pg_utf8(h->db)) {
        call.status[1] = 1;
        if (!call.output[1]) pg_failure(call, NULL);
    }
    h->broken = call.status[1];
    int tx = pq.transactionStatus(h->db);
    atomic_store(&h->state, PG_CONNECTED | ((tx == PG_IN_TX || tx == PG_FAILED_TX) ? PG_TRANSACTION : 0));
    return matrix;
}
