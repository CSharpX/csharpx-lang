// SQLite is optional. Unix builds use the platform header and library.
// Resolve the Windows system DLL once without searching the working directory
// or requiring an extra SDK import library. The table is immutable thereafter.
#ifndef _WIN32
#include <sqlite3.h>
#else
typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;
enum {
    SQLITE_OK = 0, SQLITE_NOMEM = 7, SQLITE_CANTOPEN = 14, SQLITE_TOOBIG = 18,
    SQLITE_MISMATCH = 20, SQLITE_MISUSE = 21, SQLITE_RANGE = 25,
    SQLITE_ROW = 100, SQLITE_DONE = 101, SQLITE_BLOB = 4, SQLITE_NULL = 5,
    SQLITE_OPEN_READWRITE = 2, SQLITE_OPEN_CREATE = 4, SQLITE_OPEN_FULLMUTEX = 0x10000,
    SQLITE_LIMIT_LENGTH = 0, SQLITE_LIMIT_SQL_LENGTH = 1
};
#define SQLITE_STATIC ((void (*)(void *))0)

#define CSXX_SQLITE_API(F) \
    F(int, threadsafe, (void)) \
    F(int, open_v2, (const char *, sqlite3 **, int, const char *)) \
    F(int, close_v2, (sqlite3 *)) \
    F(int, busy_timeout, (sqlite3 *, int)) \
    F(int, limit, (sqlite3 *, int, int)) \
    F(int, exec, (sqlite3 *, const char *, int (*)(void *, int, char **, char **), void *, char **)) \
    F(int, prepare_v2, (sqlite3 *, const char *, int, sqlite3_stmt **, const char **)) \
    F(int, finalize, (sqlite3_stmt *)) \
    F(int, reset, (sqlite3_stmt *)) \
    F(int, clear_bindings, (sqlite3_stmt *)) \
    F(int, bind_parameter_count, (sqlite3_stmt *)) \
    F(const char *, bind_parameter_name, (sqlite3_stmt *, int)) \
    F(int, bind_null, (sqlite3_stmt *, int)) \
    F(int, bind_text, (sqlite3_stmt *, int, const char *, int, void (*)(void *))) \
    F(int, step, (sqlite3_stmt *)) \
    F(int, column_count, (sqlite3_stmt *)) \
    F(int, column_type, (sqlite3_stmt *, int)) \
    F(const unsigned char *, column_text, (sqlite3_stmt *, int)) \
    F(int, column_bytes, (sqlite3_stmt *, int)) \
    F(int, stmt_readonly, (sqlite3_stmt *)) \
    F(int, changes, (sqlite3 *)) \
    F(int, total_changes, (sqlite3 *)) \
    F(int64_t, last_insert_rowid, (sqlite3 *)) \
    F(const char *, errmsg, (sqlite3 *))

#define SQL_SLOT(ret, name, args) static ret (*sqlite3_##name) args;
CSXX_SQLITE_API(SQL_SLOT)
#undef SQL_SLOT

static INIT_ONCE sql_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK load_sqlite(PINIT_ONCE once, PVOID parameter, PVOID *context) {
    (void)once;
    (void)parameter;
    (void)context;
    HMODULE module = LoadLibraryExW(L"winsqlite3.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) return FALSE;
#define SQL_LOAD(ret, name, args) { \
        FARPROC address = GetProcAddress(module, "sqlite3_" #name); \
        if (!address) { FreeLibrary(module); return FALSE; } \
        memcpy(&sqlite3_##name, &address, sizeof address); \
    }
    CSXX_SQLITE_API(SQL_LOAD)
#undef SQL_LOAD
    return TRUE;
}
#undef CSXX_SQLITE_API
#endif

enum { SQL_TEXT_LIMIT = 8 * 1024 * 1024, SQL_QUERY_LIMIT = 1024 * 1024, SQL_CELLS = 65536 };
enum { SQL_EXECUTE, SQL_SCALAR, SQL_QUERY, SQL_CACHED = 4 };
enum { SQL_CACHE_SLOTS = 12, SQL_CACHE_KEY_LIMIT = 256 };

// Entries belong to a single connection. No keys or bound values point into
// a managed heap when control returns to CSharpX.
typedef struct {
    sqlite3_stmt *stmt;
    int length;
    char key[SQL_CACHE_KEY_LIMIT];
} SqliteEntry;

typedef struct {
    SqliteEntry entries[SQL_CACHE_SLOTS];
    unsigned next;
} SqliteCache;

typedef struct {
    uint64_t begin;
    size_t writes;
} SqliteTransactionTrace;

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    sqlite3 *db;
    SqliteCache *cache;
    SqliteTransactionTrace trace[];
} SqliteHandle;

_Static_assert(offsetof(SqliteHandle, db) == offsetof(Instance, data), "SQLite handle ABI mismatch");

typedef struct {
    int32_t *status;
    Text **output;
} SqliteCall;

static SqliteCall sql_call(Array *status, Array *output) {
    if (!status || status->length != 2 || status->stride != sizeof(int32_t) ||
        !output || output->length != 1 || output->stride != sizeof(Text *))
        FAIL("invalid SQLite result slots");
    SqliteCall call = {(int32_t *)status->data, (Text **)output->data};
    call.status[0] = call.status[1] = 0;
    call.output[0] = NULL;
    return call;
}

static void sql_error(SqliteCall call, int code, const char *reason) {
    call.status[0] = code & 255;
    Text *message = reason ? decode_utf8(reason, (int64_t)strlen(reason), 0) : NULL;
    call.output[0] = message ? message : csxx_string("SQLite error.", 13);
}

void *csxx_sqlite_open(void *path, int32_t timeout, void *status, void *output, uint64_t tag) {
    SqliteCall call = sql_call(status, output);
    Text *file = path;
    if (!file || !file->bytes || memchr(file->data, 0, (size_t)file->bytes) ||
        !strncmp(file->data, "file:", 5)) {
        sql_error(call, SQLITE_CANTOPEN, "Expected a database file path or :memory:.");
        return NULL;
    }
#ifdef _WIN32
    if (!InitOnceExecuteOnce(&sql_once, load_sqlite, NULL, NULL)) {
        sql_error(call, SQLITE_CANTOPEN, "System winsqlite3.dll is unavailable.");
        return NULL;
    }
#endif
    if (!sqlite3_threadsafe()) {
        sql_error(call, SQLITE_MISUSE, "SQLite must be built with thread support.");
        return NULL;
    }
    sqlite3 *db = NULL;
    int flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX;
    int rc = sqlite3_open_v2(file->data, &db, flags, NULL);
    if (rc == SQLITE_OK) rc = sqlite3_busy_timeout(db, timeout);
    if (rc == SQLITE_OK) {
        sqlite3_limit(db, SQLITE_LIMIT_LENGTH, SQL_TEXT_LIMIT);
        sqlite3_limit(db, SQLITE_LIMIT_SQL_LENGTH, SQL_QUERY_LIMIT);
        rc = sqlite3_exec(db, "PRAGMA foreign_keys=ON", NULL, NULL, NULL);
    }
    if (rc != SQLITE_OK) {
        sql_error(call, rc, db ? sqlite3_errmsg(db) : "Cannot allocate a SQLite connection.");
        if (db) sqlite3_close_v2(db);
        return NULL;
    }
    size_t extra = sql_tail_enabled ? sizeof(SqliteTransactionTrace) : 0;
    SqliteHandle *handle = allocate(sizeof *handle + extra, GC_SQLITE);
    handle->class_tag = tag;
    handle->db = db;
    handle->cache = NULL;
    if (extra) handle->trace->begin = handle->trace->writes = 0;
    return handle;
}

static void sql_flush(SqliteHandle *handle) {
    if (!handle->cache) return;
    for (int i = 0; i < SQL_CACHE_SLOTS; ++i)
        sqlite3_finalize(handle->cache->entries[i].stmt);
    free(handle->cache);
    handle->cache = NULL;
}

void csxx_sqlite_close(void *value) {
    SqliteHandle *handle = value;
    if (handle && handle->object.kind == GC_SQLITE && handle->db) {
        sql_flush(handle);
        sqlite3_close_v2(handle->db);
        handle->db = NULL;
    }
}

static sqlite3 *sql_connection(SqliteHandle *handle) {
    if (!handle || handle->object.kind != GC_SQLITE || !handle->db)
        FAIL("invalid SQLite handle");
    return handle->db;
}

int64_t csxx_sqlite_last_id(void *value) {
    return sqlite3_last_insert_rowid(sql_connection(value));
}

// Input text stays rooted until finalize or clear_bindings, so SQLite can
// borrow its bytes during this call, including on the failure path.
static int sql_bind(SqliteCall call, sqlite3_stmt *stmt, Array *args) {
    if (sqlite3_bind_parameter_count(stmt) != args->length) {
        sql_error(call, SQLITE_RANGE, "Expected one parameter per '?' placeholder.");
        return SQLITE_RANGE;
    }
    Text **values = (Text **)args->data;
    for (int i = 0; i < args->length; ++i) {
        if (sqlite3_bind_parameter_name(stmt, i + 1)) {
            sql_error(call, SQLITE_RANGE, "Only anonymous '?' placeholders are supported.");
            return SQLITE_RANGE;
        }
        Text *value = values[i];
        int rc = value ? sqlite3_bind_text(stmt, i + 1, value->data, value->bytes, SQLITE_STATIC)
                       : sqlite3_bind_null(stmt, i + 1);
        if (rc != SQLITE_OK) return rc;
    }
    return SQLITE_OK;
}

static int sql_cell(SqliteCall call, sqlite3_stmt *stmt, int column, Text **slot, int *remaining) {
    int type = sqlite3_column_type(stmt, column);
    if (type == SQLITE_NULL) {
        *slot = NULL;
        return SQLITE_OK;
    }
    if (type == SQLITE_BLOB) {
        sql_error(call, SQLITE_MISMATCH, "BLOB results require explicit conversion in SQL.");
        return SQLITE_MISMATCH;
    }
    const unsigned char *data = sqlite3_column_text(stmt, column);
    if (!data) return SQLITE_NOMEM;
    int count = sqlite3_column_bytes(stmt, column);
    if (count > *remaining) {
        sql_error(call, SQLITE_TOOBIG, "SQLite results exceed 8 MiB.");
        return SQLITE_TOOBIG;
    }
    *remaining -= count;
    *slot = decode_utf8((const char *)data, count, 0);
    if (!*slot) {
        sql_error(call, SQLITE_MISMATCH, "Invalid UTF-8 in SQLite result.");
        return SQLITE_MISMATCH;
    }
    return SQLITE_OK;
}

// Only compiler safepoints can collect. Temporary cell references are copied
// into an ordinary, traced string matrix before returning to generated code.
static int sql_query(SqliteCall call, sqlite3_stmt *stmt, Array **result) {
    Text **cells = NULL;
    int count = 0, capacity = 0, remaining = SQL_TEXT_LIMIT;
    // Read the shape after the first step in case a concurrent schema
    // change required SQLite to recompile the statement.
    int rc = sqlite3_step(stmt);
    int columns = sqlite3_column_count(stmt);
    if ((rc == SQLITE_ROW || rc == SQLITE_DONE) && columns <= 0) {
        sql_error(call, SQLITE_MISUSE, "Query requires a result set.");
        return SQLITE_MISUSE;
    }
    while (rc == SQLITE_ROW) {
        if (columns > SQL_CELLS - count) {
            sql_error(call, SQLITE_TOOBIG, "SQLite results exceed 65536 cells.");
            rc = SQLITE_TOOBIG;
            break;
        }
        if (count + columns > capacity) {
            capacity = (count + columns) * 2;
            if (capacity > SQL_CELLS) capacity = SQL_CELLS;
            Text **grown = realloc(cells, (size_t)capacity * sizeof *cells);
            if (!grown) {
                rc = SQLITE_NOMEM;
                break;
            }
            cells = grown;
        }
        for (int i = 0; i < columns; ++i) {
            rc = sql_cell(call, stmt, i, &cells[count++], &remaining);
            if (rc != SQLITE_OK) break;
        }
        if (rc != SQLITE_OK) break;
        rc = sqlite3_step(stmt);
    }
    if (rc == SQLITE_DONE) {
        static const int64_t layout[] = {1, 0};
        *result = csxx_matrix(count / columns, columns, sizeof(Text *), layout);
        if (count) memcpy((*result)->data, cells, (size_t)count * sizeof *cells);
        rc = SQLITE_OK;
    }
    free(cells);
    return rc;
}

enum { SQL_OTHER, SQL_READ, SQL_WRITE, SQL_BEGIN, SQL_COMMIT, SQL_CONTROL, SQL_KINDS,
       SQL_CHECKPOINT = SQL_KINDS, SQL_TAIL_KINDS };
static const char *const sql_names[] = {"other", "read", "write", "begin", "commit", "control",
                                        "checkpoint"};

// Keep the profile independent of database size and run length. The clock
// wraps a native call, including any lock and storage waits inside SQLite.
typedef struct {
    DurationHistogram duration;
    size_t calls, hits;
    uint64_t total_ns;
} SqliteStats;

static SqliteStats sql_summary[SQL_KINDS];

static void write_sql_summary(void) {
    fputs(",\"sqlite\":{", profile_log);
    for (int i = 0; i < SQL_KINDS; ++i) {
        const SqliteStats *s = &sql_summary[i];
        fprintf(profile_log, "%s\"%s\":{\"calls\":%zu,\"cache_hits\":%zu,\"total_ns\":%" PRIu64,
                i ? "," : "", sql_names[i], s->calls, s->hits, s->total_ns);
        write_histogram("duration_ns", &s->duration);
        fputc('}', profile_log);
    }
    fputc('}', profile_log);
}

// The optional tail trace never writes during a command. The first start is
// kept separately so a loopback client can verify the shared clock against
// an isolated seed request even when it falls out of the slowest calls.
enum { SQL_TAIL_LIMIT = 32 };
typedef struct {
    uint64_t start, duration, begin;
    size_t writes;
} SqliteInterval;

typedef struct {
    uint64_t first, total;
    size_t calls, slow;
    SqliteInterval top[SQL_TAIL_LIMIT];
} SqliteTail;

static SqliteTail sql_tail[SQL_TAIL_KINDS];

static void record_sql_tail(SqliteHandle *handle, int kind, uint64_t start, uint64_t elapsed) {
    SqliteInterval interval = {start, elapsed, 0, 0};
    SqliteTransactionTrace *tx = handle->trace;
    // Count attempted writes within an explicit uppercase BEGIN/COMMIT pair.
    // This is per connection, independent of which task thread resumed it.
    if (kind == SQL_BEGIN) {
        tx->begin = start;
        tx->writes = 0;
    } else if (kind == SQL_WRITE && tx->begin) {
        ++tx->writes;
    } else if (kind == SQL_COMMIT) {
        interval.begin = tx->begin;
        interval.writes = tx->writes;
        tx->begin = tx->writes = 0;
    }
    CSXX_LOCK(stderr);
    SqliteTail *t = &sql_tail[kind];
    if (!t->calls || start < t->first) t->first = start;
    t->total += elapsed;
    t->slow += elapsed > 100000000;
    size_t n = t->calls++;
    if (n < SQL_TAIL_LIMIT || elapsed > t->top[SQL_TAIL_LIMIT - 1].duration) {
        size_t i = n < SQL_TAIL_LIMIT ? n : SQL_TAIL_LIMIT - 1;
        while (i && t->top[i - 1].duration < elapsed) {
            t->top[i] = t->top[i - 1];
            --i;
        }
        t->top[i] = interval;
    }
    CSXX_UNLOCK(stderr);
}

// Called after all workers have stopped. Only fixed labels and numbers leave
// the runtime, independent of the GC profiler and without opening a log file.
static void write_sql_tail(void) {
    fputs("CSharpX SQLite: {\"schema\":1,\"groups\":{", stderr);
    for (int i = 0; i < SQL_TAIL_KINDS; ++i) {
        const SqliteTail *t = &sql_tail[i];
        if (i == SQL_CHECKPOINT && !t->calls) continue;
        fprintf(stderr, "%s\"%s\":{\"calls\":%zu,\"first_ns\":%" PRIu64
                ",\"total_ns\":%" PRIu64 ",\"over_100ms\":%zu,\"slowest\":[",
                i ? "," : "", sql_names[i], t->calls, t->first, t->total, t->slow);
        for (size_t j = 0; j < t->calls && j < SQL_TAIL_LIMIT; ++j) {
            const SqliteInterval *p = &t->top[j];
            fprintf(stderr, "%s[%" PRIu64 ",%" PRIu64, j ? "," : "", p->start, p->duration);
            if (i == SQL_COMMIT) fprintf(stderr, ",%" PRIu64 ",%zu", p->begin, p->writes);
            fputc(']', stderr);
        }
        fputs("]}", stderr);
    }
    fputs("}}\n", stderr);
}

// This is a conservative eligibility filter, not an SQL parser. Leave
// schema changes, PRAGMAs and unknown commands on the uncached path.
static int sql_kind(const char *text) {
    size_t n = 0;
    while (n < 10 && text[n] >= 'A' && text[n] <= 'Z') ++n;
    if (text[n] && text[n] != ';' && !isspace((unsigned char)text[n])) return SQL_OTHER;
#define SQL_IS(word) (n == sizeof(word) - 1 && !memcmp(text, word, n))
    if (SQL_IS("SELECT")) return SQL_READ;
    if (SQL_IS("INSERT") || SQL_IS("UPDATE") || SQL_IS("DELETE")) return SQL_WRITE;
    if (SQL_IS("BEGIN")) return SQL_BEGIN;
    if (SQL_IS("COMMIT")) return SQL_COMMIT;
    if (SQL_IS("SAVEPOINT") || SQL_IS("RELEASE") || SQL_IS("ROLLBACK")) return SQL_CONTROL;
#undef SQL_IS
    return SQL_OTHER;
}

static SqliteEntry *sql_find(SqliteHandle *handle, const Text *sql) {
    if (!handle->cache) return NULL;
    for (int i = 0; i < SQL_CACHE_SLOTS; ++i) {
        SqliteEntry *entry = &handle->cache->entries[i];
        if (entry->stmt && entry->length == sql->bytes &&
            !memcmp(entry->key, sql->data, (size_t)sql->bytes)) return entry;
    }
    return NULL;
}

static void sql_keep(SqliteHandle *handle, const Text *sql, sqlite3_stmt *stmt) {
    if (!handle->cache) {
        handle->cache = calloc(1, sizeof *handle->cache);
        if (!handle->cache) {
            sqlite3_finalize(stmt);
            return;
        }
    }
    SqliteCache *cache = handle->cache;
    SqliteEntry *entry = &cache->entries[cache->next];
    cache->next = (cache->next + 1) % SQL_CACHE_SLOTS;
    sqlite3_finalize(entry->stmt);
    entry->stmt = stmt;
    entry->length = sql->bytes;
    memcpy(entry->key, sql->data, (size_t)sql->bytes);
}

void *csxx_sqlite_run(void *value, void *command, void *parameters, int32_t mode,
                      void *status, void *output) {
    sqlite3 *db = sql_connection(value);
    SqliteCall call = sql_call(status, output);
    Text *sql = command;
    Array *args = parameters;
    int caching = mode & SQL_CACHED;
    mode &= ~SQL_CACHED;
    if (!sql || !args || args->stride != sizeof(Text *) || mode < SQL_EXECUTE || mode > SQL_QUERY)
        FAIL("invalid SQLite command");
    if (sql->bytes > SQL_QUERY_LIMIT || memchr(sql->data, 0, (size_t)sql->bytes)) {
        sql_error(call, SQLITE_MISUSE, "SQL must be at most 1 MiB and contain no NUL.");
        return NULL;
    }

    SqliteHandle *handle = value;
    int summary_timing = profile && profile_summary;
    int timing = summary_timing || sql_tail_enabled;
    uint64_t started = timing ? profile_now() : 0;
    int kind = caching || timing ? sql_kind(sql->data) : SQL_OTHER;
    int eligible = caching && kind != SQL_OTHER && sql->bytes <= SQL_CACHE_KEY_LIMIT &&
                   (kind >= SQL_BEGIN || args->length > 0);
    if (!caching || kind == SQL_OTHER) sql_flush(handle);
    SqliteEntry *entry = eligible ? sql_find(handle, sql) : NULL;
    sqlite3_stmt *stmt = entry ? entry->stmt : NULL;
    if (entry) entry->stmt = NULL;
    const char *tail = NULL;
    Array *result = NULL;
    int rc = SQLITE_OK;
    if (!stmt) rc = sqlite3_prepare_v2(db, sql->data, sql->bytes + 1, &stmt, &tail);
    if (rc == SQLITE_OK) {
        while (tail && *tail && isspace((unsigned char)*tail)) ++tail;
        if (!stmt || (tail && *tail)) {
            sql_error(call, SQLITE_MISUSE, "Expected a single SQL statement.");
        } else if ((mode == SQL_EXECUTE) != (sqlite3_column_count(stmt) == 0)) {
            sql_error(call, SQLITE_MISUSE, "Use Execute for commands and ExecuteScalar or Query for rows.");
        } else if (mode == SQL_QUERY && !sqlite3_stmt_readonly(stmt)) {
            sql_error(call, SQLITE_MISUSE, "Query requires a read-only statement.");
        } else {
            rc = sql_bind(call, stmt, args);
        }
    }
    if (rc == SQLITE_OK && !call.status[0]) {
        if (mode == SQL_QUERY) {
            rc = sql_query(call, stmt, &result);
        } else {
            int before = sqlite3_total_changes(db);
            rc = sqlite3_step(stmt);
            if (rc == SQLITE_DONE) {
                if (sqlite3_total_changes(db) != before) call.status[1] = sqlite3_changes(db);
                rc = SQLITE_OK;
            } else if (rc == SQLITE_ROW && mode == SQL_SCALAR) {
                int remaining = SQL_TEXT_LIMIT;
                rc = sql_cell(call, stmt, 0, call.output, &remaining);
            }
        }
    }
    // Preserve the first failure before finalize resets the connection error.
    if (rc != SQLITE_OK && !call.status[0]) sql_error(call, rc, sqlite3_errmsg(db));
    if (eligible && !call.status[0]) {
        // Reset can report an error even after step returned a row.
        // A reset alone would leave SQLITE_STATIC references behind.
        rc = sqlite3_reset(stmt);
        if (rc == SQLITE_OK) rc = sqlite3_clear_bindings(stmt);
        if (rc == SQLITE_OK) {
            if (entry) entry->stmt = stmt;
            else sql_keep(handle, sql, stmt);
            stmt = NULL;
        } else sql_error(call, rc, sqlite3_errmsg(db));
    }
    rc = sqlite3_finalize(stmt);
    if (rc != SQLITE_OK && !call.status[0]) sql_error(call, rc, sqlite3_errmsg(db));
    if (timing) {
        uint64_t ended = profile_now();
        uint64_t elapsed = started && ended > started ? ended - started : 0;
        if (sql_tail_enabled) {
            // This exact maintenance call can outlive a request window. Keep
            // it uncached and leave the existing summary categories intact.
            int trace_kind = kind == SQL_OTHER && !strcmp(sql->data, "PRAGMA wal_checkpoint(PASSIVE)")
                             ? SQL_CHECKPOINT : kind;
            record_sql_tail(handle, trace_kind, started, elapsed);
        }
        if (!summary_timing) return result;
        CSXX_LOCK(profile_log);
        SqliteStats *s = &sql_summary[kind];
        ++s->calls;
        if (entry) ++s->hits;
        s->total_ns += elapsed;
        record_duration(&s->duration, elapsed);
        CSXX_UNLOCK(profile_log);
    }
    return result;
}
