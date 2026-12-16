// One readiness loop owns the active PGconn objects. Scheduler workers only
// construct managed results after the wire protocol has reached a boundary.
// The submitted handle is retained like StreamHandle. No thread follows a
// caller's GC links, arrays, transaction object or root frames.
#ifdef _WIN32
typedef WSAPOLLFD PgPoll;
#define PG_READ POLLRDNORM
#define PG_WRITE POLLWRNORM
#else
#include <poll.h>
typedef struct pollfd PgPoll;
#define PG_READ POLLIN
#define PG_WRITE POLLOUT
#endif

enum { PG_MAX_OPERATIONS = 512, PG_CANCEL_MS = 1000, PG_RESET_MS = 5000 };
enum { PG_POLL_READ = 1, PG_POLL_WRITE = 2, PG_POLL_OK = 3 };
typedef enum {
    PG_NEW, PG_CONNECT, PG_ENCODING, PG_PARSE, PG_DESCRIBE, PG_EXECUTE_ROWS,
    PG_CONTROL, PG_RESET_TX, PG_DISCARD, PG_CANCEL
} PgPhase;

typedef struct PgOp PgOp;
struct PgOp {
    PgOp *next;
    Job *job;
    PostgresHandle *handle;
    PgConn *db;
    PgCancel *cancel;
    PgPhase phase;
    int mode, capacity, waiting, reserved, sent, canceled;
    int state, status[2], index, events, want, received;
    int64_t deadline;
    PgError error;
    int count;
    const char **params;
    char *sql;
    // A length-prefixed snapshot, with -1 for SQL NULL.
    char *rows;
    int columns, cells, size, allocated;
};

static struct {
    TaskThread thread;
    PgOp *head, *tail;
    int started, notified, exiting, halt, operations;
#ifdef _WIN32
    SOCKET signal;
#else
    int signal[2];
#endif
} pg_loop;

static PgCall pg_result_slots(PgOp *op) {
    return (PgCall){op->status, NULL, &op->error};
}

// The scheduler lock protects the submission list and one coalesced wakeup.
// Windows can only poll sockets. Use a connected IPv4 loopback datagram.
static void pg_signal_open(void) {
#ifdef _WIN32
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data)) FAIL("cannot initialize PostgreSQL events");
    SOCKET fd = pg_loop.signal = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    struct sockaddr_in addr = {0};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    int length = sizeof addr;
    u_long on = 1;
    if (fd == INVALID_SOCKET || bind(fd, (struct sockaddr *)&addr, length) ||
        getsockname(fd, (struct sockaddr *)&addr, &length) ||
        connect(fd, (struct sockaddr *)&addr, length) || ioctlsocket(fd, FIONBIO, &on))
        FAIL("cannot create PostgreSQL events");
#else
    if (pipe(pg_loop.signal)) FAIL("cannot create PostgreSQL events");
    for (int i = 0; i < 2; ++i)
        if (fcntl(pg_loop.signal[i], F_SETFD, FD_CLOEXEC) < 0)
            FAIL("cannot configure PostgreSQL events");
#endif
}

static void pg_wake(void) {
    if (!pg_loop.started || pg_loop.notified) return;
#ifdef _WIN32
    if (send(pg_loop.signal, "x", 1, 0) != 1 && WSAGetLastError() != WSAEWOULDBLOCK)
        FAIL("cannot wake PostgreSQL reactor");
#else
    while (write(pg_loop.signal[1], "x", 1) != 1)
        if (errno != EINTR) FAIL("cannot wake PostgreSQL reactor");
#endif
    pg_loop.notified = 1;
}

static void pg_wake_waiters(void) {
    lock_pool();
    pg_wake();
    unlock_pool();
}

static void pg_drain_signal(void) {
    if (!pg_loop.notified) return;
    char c;
#ifdef _WIN32
    if (recv(pg_loop.signal, &c, 1, 0) != 1 && WSAGetLastError() != WSAEWOULDBLOCK)
        FAIL("cannot drain PostgreSQL events");
#else
    while (read(pg_loop.signal[0], &c, 1) != 1)
        if (errno != EINTR) FAIL("cannot drain PostgreSQL events");
#endif
    pg_loop.notified = 0;
}

static void pg_stop(void) {
    pg_loop.exiting = 1;
    pg_wake();
}

static void pg_join(void) {
    if (!pg_loop.started) return;
    lock_pool();
    pg_loop.halt = 1;
    pg_wake();
    unlock_pool();
#ifdef _WIN32
    if (WaitForSingleObject(pg_loop.thread, INFINITE) != WAIT_OBJECT_0 || !CloseHandle(pg_loop.thread))
        FAIL("cannot join PostgreSQL reactor");
    closesocket(pg_loop.signal);
    WSACleanup();
#else
    if (pthread_join(pg_loop.thread, NULL)) FAIL("cannot join PostgreSQL reactor");
    close(pg_loop.signal[0]);
    close(pg_loop.signal[1]);
#endif
}

// Snapshot the SQL and the complete parameter vector before returning the
// task. Even a string[] changed immediately by its owner cannot affect I/O.
static void pg_copy_input(PgOp *op, Text *sql, Array *input) {
    PgCall call = pg_result_slots(op);
    if (op->mode == PG_OPEN) {
        if (!pg_validate_config(call, sql, op->capacity)) return;
    } else if (op->mode < PG_BEGIN) {
        if (!pg_validate(call, sql, input)) return;
        op->count = input->length;
    } else return;
    Text **args = (Text **)input->data;
    size_t bytes = (size_t)sql->bytes + 1;
    for (int i = 0; i < op->count; ++i)
        if (args[i]) bytes += (size_t)args[i]->bytes + 1;
    op->sql = malloc(bytes);
    if (op->count) op->params = calloc((size_t)op->count, sizeof *op->params);
    if (!op->sql || (op->count && !op->params)) {
        pg_error(call, "53200", "Cannot allocate PostgreSQL command.");
        return;
    }
    memcpy(op->sql, sql->data, (size_t)sql->bytes + 1);
    char *p = op->sql + sql->bytes + 1;
    for (int i = 0; i < op->count; ++i) {
        if (!args[i]) continue;
        op->params[i] = p;
        memcpy(p, args[i]->data, (size_t)args[i]->bytes + 1);
        p += args[i]->bytes + 1;
    }
}

static int pg_buffer_row(PgOp *op, PgResult *res) {
    int cols = pq.nfields(res);
    PgCall call = pg_result_slots(op);
    if (cols < 1 || cols > PG_MAX_CELLS - op->cells) {
        pg_error(call, "54000", "PostgreSQL results exceed 65536 cells.");
        return 0;
    }
    for (int i = 0; i < cols; ++i) {
        int32_t n = pq.getisnull(res, 0, i) ? -1 : pq.getlength(res, 0, i);
        if (n < -1 || n > PG_BYTES - (op->size - op->cells * 4)) {
            pg_error(call, "54000", "PostgreSQL results exceed 8 MiB.");
            return 0;
        }
        int needed = op->size + 4 + (n > 0 ? n : 0);
        if (needed > op->allocated) {
            int capacity = op->allocated ? op->allocated * 2 : 256;
            if (capacity < needed) capacity = needed;
            if (capacity > PG_BYTES + PG_MAX_CELLS * 4) capacity = PG_BYTES + PG_MAX_CELLS * 4;
            char *buffer = realloc(op->rows, (size_t)capacity);
            if (!buffer) {
                pg_error(call, "53200", "Cannot allocate PostgreSQL results.");
                return 0;
            }
            op->rows = buffer;
            op->allocated = capacity;
        }
        memcpy(op->rows + op->size, &n, 4);
        if (n > 0) memcpy(op->rows + op->size + 4, pq.getvalue(res, 0, i), (size_t)n);
        op->size = needed;
        ++op->cells;
    }
    return 1;
}

static const char *pg_command(int mode) {
    return mode == PG_BEGIN ? "BEGIN" : mode == PG_COMMIT ? "COMMIT" : "ROLLBACK";
}

// Keep reading through ReadyForQuery on recoverable SQL errors. A local
// budget failure or an unexpected protocol response retires the connection.
static void pg_result(PgOp *op, PgResult *res) {
    PgCall call = pg_result_slots(op);
    int kind = pq.resultStatus(res);
    if (op->phase == PG_EXECUTE_ROWS && kind == PG_SINGLE) {
        if (!pg_buffer_row(op, res)) op->status[1] = 1;
        return;
    }
    op->received = 1;
    if (op->phase == PG_EXECUTE_ROWS && op->mode != PG_EXECUTE && kind == PG_ROWS) {
        op->columns = pq.nfields(res);
        if (op->columns <= 0 || op->cells % op->columns) pg_failure(call, NULL);
    } else if (kind != PG_COMMAND) {
        pg_failure(call, res);
        if (op->mode >= PG_BEGIN) op->status[1] = 1;
    } else if (op->phase == PG_EXECUTE_ROWS) {
        if (op->mode != PG_EXECUTE) {
            pg_failure(call, NULL);
            return;
        }
        uint64_t changed = strtoull(pq.cmdTuples(res), NULL, 10);
        if (changed > INT32_MAX) pg_error(call, "22003", "Affected rows overflow Int32.");
        else op->status[0] = (int32_t)changed;
    } else if (op->phase == PG_DESCRIBE) {
        pg_described(call, res, op->count, op->mode);
    } else if (op->phase == PG_CONTROL) {
        if (op->mode == PG_COMMIT && !strcmp(pq.cmdStatus(res), "ROLLBACK")) {
            pg_error(call, "25P02", "PostgreSQL rolled back the failed transaction.");
        } else if (strcmp(pq.cmdStatus(res), pg_command(op->mode))) {
            pg_error(call, "25000", "Unexpected PostgreSQL transaction state.");
            op->status[1] = 1;
        }
    }
}

static void pg_send(PgOp *op, PgPhase phase) {
    PgConn *db = op->db;
    op->phase = phase;
    op->received = 0;
    int ok = 0;
    switch (phase) {
        case PG_ENCODING: ok = pq.sendQuery(db, "SET client_encoding = 'UTF8'"); break;
        case PG_PARSE: ok = pq.sendPrepare(db, "", op->sql, 0, NULL); break;
        case PG_DESCRIBE: ok = pq.sendDescribePrepared(db, ""); break;
        case PG_EXECUTE_ROWS:
            ok = pq.sendQueryPrepared(db, "", op->count, op->params, NULL, NULL, 0)
                && pq.setSingleRowMode(db);
            break;
        case PG_CONTROL: ok = pq.sendQuery(db, pg_command(op->mode)); break;
        case PG_RESET_TX: ok = pq.sendQuery(db, "ROLLBACK"); break;
        case PG_DISCARD: ok = pq.sendQuery(db, "DISCARD ALL"); break;
        default: FAIL("invalid PostgreSQL send phase");
    }
    if (!ok) pg_failure(pg_result_slots(op), NULL);
    else op->sent = 1;
}

// A cancellation packet has a separate socket. Hold the original lease
// until the packet finishes or times out, and never lend that backend again.
static int pg_cancel_step(PgOp *op, int64_t now) {
    if (op->phase != PG_CANCEL) {
        op->canceled = 1;
        if (!op->sent || !pq.async_cancel) return 1;
        op->cancel = pq.cancelCreate(op->db);
        if (!op->cancel || !pq.cancelStart(op->cancel)) return 1;
        op->phase = PG_CANCEL;
        op->deadline = now + PG_CANCEL_MS;
        op->want = PG_WRITE;
        return 0;
    }
    if (now >= op->deadline) return 1;
    if (op->want && !op->events) return 0;
    int result = pq.cancelPoll(op->cancel);
    if (result != PG_POLL_READ && result != PG_POLL_WRITE) return 1;
    op->want = result == PG_POLL_READ ? PG_READ : PG_WRITE;
    return 0;
}

// Returns 1 at a terminal state, 0 to wait for the indicated readiness or
// to yield after one bounded batch of buffered results.
static int pg_step(PgOp *op, int64_t now, int exiting) {
    PgCall call = pg_result_slots(op);
    if (exiting || op->canceled || (op->job->args[0] && csxx_cancelled((void *)(uintptr_t)op->job->args[0])))
        return pg_cancel_step(op, now);
    if (op->error.message && !op->sent) return 1;
    if (op->deadline && now >= op->deadline) {
        pg_error(call, op->waiting ? "53300" : "08001", op->waiting ?
                 "PostgreSQL pool wait timed out." : "PostgreSQL connection timed out.");
        op->status[1] = 1;
        return 1;
    }
    if (op->want && !op->events) return 0;
    op->want = 0;
    if (op->phase == PG_NEW) {
        if (op->mode == PG_OPEN) {
            int acquired = pg_acquire(call, op->sql, op->capacity, &op->db, &op->waiting);
            if (acquired < 1) return acquired == 0;
            op->reserved = 1;
            if (!op->db) {
                op->db = pq.connectStart(op->sql);
                if (!op->db || pq.socket(op->db) < 0) goto open_error;
                pq.setNoticeProcessor(op->db, pg_ignore_notice, NULL);
                op->phase = PG_CONNECT;
                op->want = PG_WRITE;
                return 0;
            }
            if (pq.status(op->db) != PG_OK) goto open_error;
            if (pg_utf8(op->db)) return 1;
            if (pq.setnonblocking(op->db, 1)) goto open_error;
            pg_send(op, PG_ENCODING);
        } else {
            if (op->mode == PG_CLOSE && !op->capacity) return 1;
            if (pq.setnonblocking(op->db, 1)) goto transport_error;
            if (op->mode == PG_CLOSE)
                pg_send(op, pq.transactionStatus(op->db) == PG_IDLE ? PG_DISCARD : PG_RESET_TX);
            else pg_send(op, op->mode >= PG_BEGIN ? PG_CONTROL : PG_PARSE);
        }
    } else if (op->phase == PG_CONNECT) {
        int result = pq.connectPoll(op->db);
        if (result == PG_POLL_READ || result == PG_POLL_WRITE) {
            op->want = result == PG_POLL_READ ? PG_READ : PG_WRITE;
            return 0;
        }
        if (result != PG_POLL_OK || pq.setnonblocking(op->db, 1)) goto open_error;
        if (pg_utf8(op->db)) return 1;
        pg_send(op, PG_ENCODING);
    }

    if (op->status[1]) return 1;
    if ((op->events & (PG_READ | POLLERR | POLLHUP)) && !pq.consumeInput(op->db)) goto transport_error;
    for (int batch = 0; batch < 64; ++batch) {
        int pending = pq.flush(op->db);
        if (pending < 0) goto transport_error;
        if (pending || pq.isBusy(op->db)) {
            op->want = PG_READ | (pending ? PG_WRITE : 0);
            return 0;
        }
        PgResult *res = pq.getResult(op->db);
        if (res) {
            pg_result(op, res);
            pq.clear(res);
            if (op->status[1]) return 1;
            continue;
        }
        op->sent = 0;
        if (!op->received) goto transport_error;
        if (op->error.message) return 1;
        if (op->phase == PG_PARSE) pg_send(op, PG_DESCRIBE);
        else if (op->phase == PG_DESCRIBE) pg_send(op, PG_EXECUTE_ROWS);
        else if (op->phase == PG_RESET_TX) pg_send(op, PG_DISCARD);
        else {
            if (op->phase == PG_CONTROL && pq.transactionStatus(op->db) !=
                (op->mode == PG_BEGIN ? PG_IN_TX : PG_IDLE)) {
                pg_error(call, "25000", "Unexpected PostgreSQL transaction state.");
                op->status[1] = 1;
            }
            return 1;
        }
        if (op->status[1]) return 1;
    }
    return 0;

open_error:
    pg_error(call, "08001", "Could not open a UTF-8 PostgreSQL connection.");
    op->status[1] = 1;
    return 1;
transport_error:
    pg_failure(call, NULL);
    return 1;
}

// Only this thread has network ownership. Restore blocking mode at a clean
// boundary to allow a subsequent synchronous command on the same lease.
static void pg_publish(PgOp *op) {
    if (op->waiting) {
        pg_lock();
        if (!--pg_pool.waiting && !pg_pool.total) {
            pg_pool.capacity = 0;
            memset(pg_pool.key, 0, sizeof pg_pool.key);
        }
        pg_unlock();
    }
    if (op->cancel) pq.cancelFinish(op->cancel);
    int drop = op->status[1] || (op->canceled && op->sent);
    if (op->mode == PG_OPEN && (op->error.message || op->canceled)) drop = 1;
    if (op->mode == PG_CLOSE && (op->error.message || op->canceled || !op->capacity)) drop = 1;
    if (op->db && !drop && (pq.status(op->db) != PG_OK || pq.setnonblocking(op->db, 0) ||
        (op->mode == PG_CLOSE ? pq.transactionStatus(op->db) != PG_IDLE : !pg_utf8(op->db)))) {
        if (!op->error.message) pg_failure(pg_result_slots(op), NULL);
        drop = 1;
    }
    if (drop && op->reserved) {
        pg_drop(op->db, op->capacity);
        op->db = NULL;
    }
    if (op->mode == PG_CLOSE) {
        if (op->db) pg_release_slot(op->db);
        op->db = NULL;
        // Match synchronous Close. A failed reset still retires its lease.
        op->error.message = NULL;
    }
    op->state = 0;
    if (op->db) {
        int tx = pq.transactionStatus(op->db);
        op->state = PG_CONNECTED | ((tx == PG_IN_TX || tx == PG_FAILED_TX) ? PG_TRANSACTION : 0);
    }
    free(op->params);
    free(op->sql);
    lock_pool();
    --pg_loop.operations;
    op->job->external_result = op;
    ready_job(op->job);
    unlock_pool();
}

#ifdef _WIN32
static unsigned __stdcall pg_reactor(void *context) {
#else
static void *pg_reactor(void *context) {
#endif
    (void)context;
    PgOp *active = NULL, **tail = &active;
    PgPoll polls[PG_MAX_OPERATIONS + 1] = {0};
#ifdef _WIN32
    polls[0].fd = pg_loop.signal;
#else
    polls[0].fd = pg_loop.signal[0];
#endif
    polls[0].events = PG_READ;
    for (;;) {
        lock_pool();
        pg_drain_signal();
        if (pg_loop.halt) {
            unlock_pool();
            break;
        }
        *tail = pg_loop.head;
        pg_loop.head = pg_loop.tail = NULL;
        int exiting = pg_loop.exiting;
        unlock_pool();
        int n = 1;
        int64_t until = 0;
        tail = &active;
        while (*tail) {
            PgOp *op = *tail;
            int done = pg_step(op, task_now(), exiting);
            op->events = 0;
            if (!done && op->want) {
                int fd = op->cancel ? pq.cancelSocket(op->cancel) : pq.socket(op->db);
                if (fd < 0) {
                    pg_failure(pg_result_slots(op), NULL);
                    done = 1;
                } else {
                    op->index = n;
                    polls[n].fd = fd;
                    polls[n].events = (short)op->want;
                    polls[n++].revents = 0;
                }
            }
            if (done) {
                *tail = op->next;
                pg_publish(op);
                continue;
            }
            if (op->deadline && (!until || op->deadline < until)) until = op->deadline;
            if (!op->want && !op->waiting) until = 1;
            tail = &op->next;
        }
        int64_t ms = until ? until - task_now() : -1;
        if (until && ms < 0) ms = 0;
#ifdef _WIN32
        // Bound the delay even if a loopback datagram was lost.
        if (ms < 0 || ms > 500) ms = 500;
        int result = WSAPoll(polls, (ULONG)n, (int)ms);
        if (result < 0 && WSAGetLastError() != WSAEINTR) FAIL("PostgreSQL socket poll failed");
#else
        int result = poll(polls, (nfds_t)n, (int)ms);
        if (result < 0 && errno != EINTR) FAIL("PostgreSQL socket poll failed");
#endif
        if (result > 0) {
            for (PgOp *op = active; op; op = op->next)
                if (op->want) op->events = polls[op->index].revents;
        }
    }
    return 0;
}

static void pg_submit(PgOp *op) {
    lock_pool();
    if (!pg_loop.started) {
        pg_signal_open();
#ifdef _WIN32
        pg_loop.thread = (HANDLE)_beginthreadex(NULL, 0, pg_reactor, NULL, 0, NULL);
        if (!pg_loop.thread) FAIL("cannot start PostgreSQL reactor");
#else
        if (pthread_create(&pg_loop.thread, NULL, pg_reactor, NULL))
            FAIL("cannot start PostgreSQL reactor");
#endif
        pg_loop.started = 1;
    }
    if (pg_loop.tail) pg_loop.tail->next = op;
    else pg_loop.head = op;
    pg_loop.tail = op;
    pg_wake();
    unlock_pool();
}

// Materialize the graph on the job heap. No allocation can trigger a GC
// until this entry returns. The normal task join adopts all nested strings.
static uint64_t pg_decode_rows(PgOp *op) {
    static const int64_t layout[] = {1, 0};
    Array *matrix = NULL;
    if (op->mode == PG_QUERY)
        matrix = csxx_matrix(op->cells / op->columns, op->columns, sizeof(Text *), layout);
    char *p = op->rows;
    Text *scalar = NULL;
    for (int i = 0; i < op->cells; ++i) {
        int32_t n;
        memcpy(&n, p, 4);
        p += 4;
        if (n < 0) continue;
        Text *field = decode_utf8(p, n, 0);
        if (!field) {
            pg_error(pg_result_slots(op), "22021", "Invalid PostgreSQL UTF-8 result.");
            pg_drop(op->db, op->capacity);
            op->db = NULL;
            op->state = 0;
            return 0;
        }
        p += n;
        if (matrix) ((Text **)matrix->data)[i] = field;
        else if (!i) scalar = field;
    }
    return matrix ? (uintptr_t)matrix : (uintptr_t)scalar;
}

static uint64_t pg_finish(const uint64_t *args) {
    PgOp *op = running_job->external_result;
    running_job->external_result = NULL;
    uint64_t value = 0;
    if (!op->error.message && !op->canceled) {
        if (op->mode == PG_QUERY || op->mode == PG_SCALAR) value = pg_decode_rows(op);
        else if (op->mode == PG_EXECUTE) value = (uint64_t)op->status[0];
    }
    if (op->canceled) {
        file_cancel(args[2]);
    } else if (op->error.message) {
        // Exception.Message and PostgresException.SqlState are the only
        // reference fields. As in csxx_raise, publish the fully built object.
        static const int64_t fields[] = {2, 0, sizeof(Text *)};
        Instance *error = csxx_object(2 * sizeof(Text *), fields, args[1]);
        Text *data[] = {
            csxx_string(op->error.message, (int64_t)strlen(op->error.message)),
            csxx_string(op->error.state, 5)
        };
        memcpy(error->data, data, sizeof data);
        csxx_pending = error;
    }
    PostgresHandle *h = op->handle;
    h->db = op->db;
    h->pooled = op->capacity;
    atomic_store_explicit(&h->state, op->state, memory_order_release);
    postgres_discard(h);
    free(op->rows);
    free(op);
    return value;
}

void *csxx_postgres_completed(void) {
    return allocate(sizeof(Task), GC_TASK);
}

void *csxx_postgres_async(PostgresHandle *h, int32_t mode, Text *sql, Array *input,
                          int32_t capacity, int32_t timeout, CancelToken *token,
                          void *scope, uint64_t error_tag, uint64_t canceled_tag) {
    int state = csxx_postgres_state(h);
    if (!h || h->object.kind != GC_POSTGRES || (state & PG_BUSY) ||
        mode < PG_EXECUTE || mode > PG_CLOSE || !sql || !input || input->stride != sizeof(Text *) ||
        (mode == PG_OPEN ? state || timeout <= 0 : !(state & PG_CONNECTED)) ||
        ((mode == PG_BEGIN) != (scope != NULL))) FAIL("invalid asynchronous PostgreSQL operation");
    if (token && csxx_cancelled(token)) {
        Task *task = csxx_postgres_completed();
        void *saved = csxx_pending;
        file_cancel(canceled_tag);
        task->error = csxx_pending;
        csxx_pending = saved;
        return task;
    }
    lock_pool();
    if (pg_loop.operations == PG_MAX_OPERATIONS) {
        unlock_pool();
        return NULL;
    }
    ++pg_loop.operations;
    unlock_pool();
    uint64_t args[] = {(uintptr_t)token, error_tag, canceled_tag};
    Task *task = start_job(pg_finish, 3, args, 0, 1, 0, mode == PG_QUERY || mode == PG_SCALAR, 1);
    if (!task) {
        lock_pool();
        --pg_loop.operations;
        unlock_pool();
        return NULL;
    }
    task->owner_result = scope;
    PgOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate PostgreSQL operation");
    op->job = task->job;
    op->handle = h;
    op->mode = mode;
    op->capacity = mode == PG_OPEN ? capacity : h->pooled;
    if (mode == PG_OPEN) op->deadline = task_now() + timeout;
    if (mode == PG_CLOSE) op->deadline = task_now() + PG_RESET_MS;
    op->db = h->db;
    op->reserved = h->db != NULL;
    pg_copy_input(op, sql, input);
    atomic_fetch_add_explicit(&h->owners, 1, memory_order_relaxed);
    atomic_store_explicit(&h->state, state | PG_BUSY, memory_order_release);
    pg_submit(op);
    return task;
}
