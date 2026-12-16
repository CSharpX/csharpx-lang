// One process-wide poll loop serves the loopback listeners. Connection
// progress never needs a parked compute thread or a file worker.
#ifdef _WIN32
typedef WSAPOLLFD ListenerPoll;
#define LISTENER_IN POLLRDNORM
#define LISTENER_OUT POLLWRNORM
#else
typedef struct pollfd ListenerPoll;
#define LISTENER_IN POLLIN
#define LISTENER_OUT POLLOUT
#endif

typedef enum { ACCEPTING, HEADERS, CONTINUE_WRITE, BODY, REPLY } ListenerPhase;
typedef struct ListenerOp ListenerOp;
struct ListenerOp {
    ListenerOp *next;
    Job *job;
    CancelToken *token;
    ListenerSockets *sockets;
    ListenerSocket fd;
    Tls *ssl;
    int want;
    ListenerPhase phase;
    int64_t deadline;
    const char *error;
    int slot, index, canceled, done, requests;
    int used, end, received, sent;
    ListenerRequest request;
    char *headers, *body;
    int charged, budget_denied, response_bytes;
    char *wire;
    ListenerTrace *trace;
    // One private request fragment or an immutable response. No pointers
    // into this storage escape the completion job.
    char small[256];
};

static struct {
    TaskThread thread;
    ListenerOp *head, *tail;
    ListenerSocket signal[2];
    int started, notified;
    // Only the reactor reads sockets. Never publish this shared scratch.
    char scratch[HEADER_LIMIT];
} listener_loop;

// Notifications coalesce under pool_lock. A cancellation cannot get lost
// between checking a token and entering poll. Windows polls sockets only.
static int listener_signals(ListenerSocket *ends) {
#ifdef _WIN32
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data)) return 0;
    struct sockaddr_in addresses[2] = {0};
    for (int i = 0; i < 2; ++i) {
        ends[i] = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
        struct sockaddr_in *a = &addresses[i];
        a->sin_family = AF_INET;
        a->sin_addr.s_addr = htonl(listener_address);
        ListenerLength length = sizeof *a;
        if (ends[i] == NO_SOCKET || bind(ends[i], (struct sockaddr *)a, length) ||
            getsockname(ends[i], (struct sockaddr *)a, &length)) return 0;
    }
    for (int i = 0; i < 2; ++i)
        if (connect(ends[i], (struct sockaddr *)&addresses[1-i], sizeof addresses[0])) return 0;
#else
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, ends)) return 0;
#endif
    return listener_configure(ends[0]) && listener_configure(ends[1]);
}

static void listener_wake(void) {
    if (!listener_loop.started || listener_loop.notified) return;
    while (send(listener_loop.signal[1], "x", 1, 0) != 1)
        if (!listener_retry()) FAIL("cannot wake HTTP listener");
    listener_loop.notified = 1;
}

static int listener_send_some(ListenerOp *op, const char *data, int size) {
    if (op->sent >= size) return 1;
    int remaining = size - op->sent;
    if (remaining > 65536) remaining = 65536;
    if (op->ssl) {
        int written = tls_io(op->ssl, NULL, data + op->sent, remaining, 0, &op->want);
        if (written > 0) op->sent += written;
        else if (!written) op->error = "Could not write HTTPS response.";
        return op->sent == size;
    }
#ifdef _WIN32
    int n = send(op->fd, data + op->sent, remaining, 0);
#else
    int n = (int)send(op->fd, data + op->sent, (size_t)remaining, MSG_NOSIGNAL);
#endif
    if (n > 0) op->sent += n;
    else if (!n || !listener_retry()) op->error = "Could not write HTTP response.";
    return op->sent == size;
}

static int listener_receive_some(ListenerOp *op, char *data, int size, int *count) {
    int remaining = size - *count;
    if (remaining > 65536) remaining = 65536;
    if (op->ssl) {
        int received = tls_io(op->ssl, data + *count, NULL, remaining, 0, &op->want);
        if (received > 0) *count += received;
        else if (!received) op->error = "HTTPS handshake or read failed.";
        return received > 0;
    }
    int n = (int)recv(op->fd, data + *count, remaining, 0);
    if (n > 0) *count += n;
    else if (!n || !listener_retry()) op->error = "Incomplete HTTP request.";
    return n > 0;
}

// Keep the full receive window even on the small path. A shorter recv
// could hide extra bytes after a request or split a coalesced upload.
static int listener_receive_headers(ListenerOp *op) {
    if (op->headers != op->small)
        return listener_receive_some(op, op->headers, HEADER_LIMIT, &op->used);
    int start = op->used;
    if (!listener_receive_some(op, listener_loop.scratch, HEADER_LIMIT, &op->used)) return 0;
    if ((size_t)op->used > sizeof op->small) {
        op->headers = malloc(HEADER_LIMIT);
        if (!op->headers) {
            op->error = "Cannot allocate HTTP headers.";
            return 0;
        }
        if (op->trace) op->trace->read_buffer_bytes += HEADER_LIMIT;
        memcpy(op->headers, op->small, (size_t)start);
    }
    memcpy(op->headers + start, listener_loop.scratch + start, (size_t)(op->used - start));
    return 1;
}

// Limit work per ready socket. A peer transferring a large body must
// yield to other accepts, reads, writes and deadline notifications.
static void listener_progress(ListenerOp *op) {
    if (op->phase == REPLY) {
        if (op->trace && !op->trace->writing) op->trace->writing = profile_now();
        // The response is one immutable wire image. A short write advances
        // one cursor, including when the write straddles the header boundary.
        op->done = listener_send_some(op, op->headers, op->used + op->request.length);
        op->response_bytes = op->sent;
        return;
    }
    if (op->phase == ACCEPTING && op->fd == NO_SOCKET) {
        struct sockaddr_in address = {0};
        ListenerLength length = sizeof address;
        op->fd = accept(op->sockets->server, (struct sockaddr *)&address, &length);
        if (op->fd == NO_SOCKET) {
            if (!listener_retry()) op->error = "Could not accept HTTP connection.";
            return;
        }
        if (!listener_peer_allowed(op->sockets, &address) ||
            !listener_configure(op->fd)) {
            op->error = "HTTP peer rejected or socket setup failed.";
            return;
        }
        if (op->sockets->sessions) {
            // The owner may rotate the context while we are off the lock.
            // Only the small reference acquisition needs serialization.
            lock_pool();
            TlsContext *ctx = op->sockets->tls_context;
            int pinned = tls.SSL_CTX_up_ref(ctx);
            unlock_pool();
            if (pinned == 1) {
                op->ssl = tls_begin(ctx, (int)op->fd);
                tls.SSL_CTX_free(ctx);
            }
            if (!op->ssl) {
                op->error = "Cannot create TLS session.";
                return;
            }
        }
    }
    if (op->phase == ACCEPTING) {
        ++op->requests;
        if (op->trace) {
            op->trace->accepted = profile_now();
            op->trace->request_number = op->requests;
        }
        op->headers = op->small;
        op->end = 3;
        op->phase = HEADERS;
    }
    if (op->phase == HEADERS) {
        if (!listener_receive_headers(op)) return;
        while (op->end < op->used && memcmp(op->headers + op->end - 3, "\r\n\r\n", 4))
            ++op->end;
        if (op->end >= op->used) {
            if (op->used == HEADER_LIMIT) op->error = "HTTP headers exceed 16 KiB.";
            return;
        }
        ++op->end;
        op->error = listener_headers(op->headers, op->end, &op->request);
        if (op->error) return;
        if (op->request.length > op->sockets->max_body) {
            op->error = "HTTP body exceeds MaxRequestBodyBytes.";
            return;
        }
        op->received = op->used - op->end;
        if (op->received > op->request.length) {
            op->error = "Unexpected bytes after HTTP request.";
            return;
        }
        if (!listener_charge(op->sockets, op->request.length)) {
            op->budget_denied = 1;
            op->error = listener_budget_error;
            return;
        }
        op->charged = op->request.length;
        if (op->received == op->request.length) {
            op->done = 1;
            return;
        }
        // The full body stays charged even if it fits after the headers.
        size_t capacity = op->headers == op->small ? sizeof op->small : HEADER_LIMIT;
        if ((size_t)(op->end + op->request.length) > capacity) {
            op->body = malloc((size_t)op->request.length);
            if (!op->body) {
                op->error = "Cannot allocate HTTP request body.";
                return;
            }
            if (op->trace) op->trace->read_buffer_bytes += op->request.length;
            memcpy(op->body, op->headers + op->end, (size_t)op->received);
        }
        op->phase = !op->received && op->request.expect_continue ? CONTINUE_WRITE : BODY;
    }
    if (op->phase == CONTINUE_WRITE) {
        static const char interim[] = "HTTP/1.1 100 Continue\r\n\r\n";
        if (!listener_send_some(op, interim, sizeof interim - 1)) return;
        op->phase = BODY;
    }
    if (op->phase == BODY) {
        char *body = op->body ? op->body : op->headers + op->end;
        if (listener_receive_some(op, body, op->request.length, &op->received))
            op->done = op->received == op->request.length;
    }
}

// Only the reactor owns idle descriptors. Each entry holds a native table
// reference, no job, worker, managed root or request/response buffer.
struct IdleConnection {
    IdleConnection *next, **link, *ready_next;
    ListenerSockets *sockets;
    ListenerSocket fd;
    int64_t deadline;
    Tls *ssl;
    int index, requests, readable, want;
};

static IdleConnection *parked;

static void listener_unpark(IdleConnection *idle, ListenerOp *op) {
    *idle->link = idle->next;
    if (idle->next) idle->next->link = idle->link;
    if (op) {
        op->fd = idle->fd;
        op->requests = idle->requests;
        op->ssl = idle->ssl;
    } else {
        if (idle->ssl) tls.SSL_free(idle->ssl);
        CLOSE_SOCKET(idle->fd);
    }
    --idle->sockets->parked;
    listener_unref(idle->sockets);
    free(idle);
}

static void listener_park(ListenerOp *op) {
    ListenerSockets *s = op->sockets;
    if (!op->requests || s->draining || listener_exiting || s->parked >= s->capacity) return;
    IdleConnection *idle = calloc(1, sizeof *idle);
    if (!idle) return; // Reuse is optional even after a successful write.
    idle->fd = op->fd;
    idle->ssl = op->ssl;
    op->ssl = NULL;
    op->fd = NO_SOCKET;
    idle->sockets = s;
    idle->requests = op->requests;
    idle->deadline = task_now() + s->idle_ms;
    idle->index = -1;
    idle->link = &parked;
    idle->next = parked;
    if (parked) parked->link = &idle->next;
    parked = idle;
    ++s->parked;
    ++s->references;
}

// Classify peers once per poll. The second list is oldest first. A readable
// peer with no outstanding accept stays off the poll set until a submission
// wakes us, so pending data cannot spin the loop.
static void listener_idle_events(ListenerPoll *set, int failed) {
    int64_t now = task_now();
    for (IdleConnection *i = parked; i; i = i->next) i->sockets->readable = NULL;
    for (IdleConnection *i = parked, *next; i; i = next) {
        next = i->next;
        ListenerSockets *s = i->sockets;
        if (failed || listener_exiting || s->draining || s->references == s->parked ||
            now >= i->deadline) {
            listener_unpark(i, NULL);
            continue;
        }
        if (i->index >= 0 && set[i->index].revents) {
            // EOF between requests is normal. Never deliver it as a failed
            // GetContextAsync or consume an outstanding accept for it.
            char byte;
            int n = i->ssl ? tls_io(i->ssl, &byte, NULL, 1, 1, &i->want)
                           : (int)recv(i->fd, &byte, 1, MSG_PEEK);
            if (!n || (n < 0 && !i->ssl && !listener_retry())) {
                listener_unpark(i, NULL);
                continue;
            }
            i->readable = n > 0;
        }
        if (i->readable) {
            i->ready_next = s->readable;
            s->readable = i;
        }
    }
}

// One failed nonblocking accept drains a listener for this turn. Alternate
// between new clients and readable peers when both classes have work.
static void listener_dispatch(ListenerOp *op, int ready) {
    ListenerSockets *s = op->sockets;
    if (op->phase == ACCEPTING) {
        if (ready && !s->drained && (!s->readable || s->prefer_new)) {
            unlock_pool();
            listener_progress(op);
            lock_pool();
            s->prefer_new = 0;
            if (op->error || op->phase != ACCEPTING) return;
            s->drained = 1;
        }
        if (!s->readable || s->draining) return;
        IdleConnection *idle = s->readable;
        s->readable = idle->ready_next;
        listener_unpark(idle, op);
        s->prefer_new = 1;
    } else if (!ready) return;
    unlock_pool();
    listener_progress(op);
    lock_pool();
}

// A successful read retains its input until the decoder has copied the
// strings. Return all other storage before making the slot available again.
static void listener_release_buffers(ListenerOp *op) {
    char *buffer = op->phase == REPLY ? op->wire : op->headers;
    if (buffer != op->small) free(buffer);
    free(op->body);
    listener_refund(op->sockets, op->charged);
    op->wire = op->headers = op->body = NULL;
    op->charged = 0;
}

// Take the final socket measurements before the table reference moves
// away. The trace itself goes to the completion worker for serialization.
static void listener_trace_publish(ListenerOp *op) {
    ListenerTrace *trace = op->trace;
    ListenerSockets *s = op->sockets;
    uint64_t now = profile_now();
    if (s) trace->peak = atomic_load_explicit(&s->peak_buffered, memory_order_relaxed);
    if (op->phase == REPLY) {
        trace->sent = op->response_bytes;
        trace->parked = op->slot >= 0 && op->fd == NO_SOCKET && op->requests && op->done;
    } else if (op->done && !op->error && !op->canceled) {
        trace->read_end = now;
        return;
    }
    trace->finished = now;
    if (op->canceled) trace->outcome = "canceled";
    else if (op->budget_denied) trace->outcome = "budget";
    else if (op->error == listener_timeout_error) trace->outcome = "timeout";
    else if (op->phase != REPLY && op->slot < 0) trace->outcome = "capacity";
    else if (!op->error) trace->outcome = "ok";
    else if (!s || s->stopped || listener_exiting) trace->outcome = "stopped";
    else trace->outcome = op->phase == REPLY ? "write_error" : "read_error";
}

// Publish the reserved job once. The completion worker owns all subsequent
// managed allocation, exception construction and UTF-8 decoding.
static void listener_publish(ListenerOp *op) {
    ListenerSockets *sockets = op->sockets;
    if (op->phase == REPLY || op->error || op->canceled)
        listener_release_buffers(op);
    if (op->slot >= 0) {
        sockets->reserved[op->slot] = 0;
        if (op->phase == REPLY) {
            if (op->requests) --sockets->parking;
            if (op->done && !op->error && !op->canceled) listener_park(op);
        } else {
            if (!--sockets->readers && sockets->draining) listener_stop_accepting(sockets);
            if (op->done && !op->error && !op->canceled) {
                sockets->clients[op->slot] = op->fd;
                if (op->ssl) {
                    sockets->sessions[op->slot] = op->ssl;
                    op->ssl = NULL;
                }
                op->fd = NO_SOCKET;
            }
        }
    }
    if (op->trace) listener_trace_publish(op);
    if (op->ssl) {
        // A completed final write can send close_notify. Never wait for
        // the peer here, or attempt further I/O after a fatal TLS error.
        if (op->phase == REPLY && op->done && !op->error && !op->canceled)
            tls.SSL_shutdown(op->ssl);
        tls.SSL_free(op->ssl);
        op->ssl = NULL;
    }
    if (op->fd != NO_SOCKET) CLOSE_SOCKET(op->fd);
    if (op->phase == REPLY && sockets) listener_unref(sockets);
    op->job->external_result = op;
    ready_job(op->job);
}

static void listener_poll_reserve(ListenerPoll **set, int *capacity, int need) {
    if (*capacity >= need) return;
    *capacity = need * 2;
    ListenerPoll *larger = realloc(*set, (size_t)*capacity * sizeof **set);
    if (!larger) FAIL("cannot allocate HTTP poll descriptors");
    *set = larger;
}

#ifdef _WIN32
static unsigned __stdcall listener_reactor(void *context) {
#else
static void *listener_reactor(void *context) {
#endif
    (void)context;
#ifndef _WIN32
    // OpenSSL writes through a socket BIO without MSG_NOSIGNAL. Keep a
    // disconnected client from signaling the process. Only this thread
    // performs TLS I/O, and the caller's signal policy remains unchanged.
    sigset_t blocked;
    sigemptyset(&blocked);
    sigaddset(&blocked, SIGPIPE);
    if (pthread_sigmask(SIG_BLOCK, &blocked, NULL)) FAIL("cannot block reactor SIGPIPE");
#endif
    ListenerOp *active = NULL, **tail = &active;
    ListenerPoll *set = NULL;
    int capacity = 0, failed = 0;
    uint64_t turn = 0;
    for (;;) {
        lock_pool();
        if (listener_loop.notified) {
            char signal;
            if (recv(listener_loop.signal[0], &signal, 1, 0) == 1)
                listener_loop.notified = 0;
        }
        if (listener_loop.head) {
            *tail = listener_loop.head;
            listener_loop.head = listener_loop.tail = NULL;
        }
        listener_idle_events(set, failed);
        if (pool.stopping) {
            unlock_pool();
            break;
        }
        for (ListenerOp *op = active; op; op = op->next)
            if (op->phase == ACCEPTING) op->sockets->drained = 0;
        tail = &active;
        while (*tail) {
            ListenerOp *op = *tail;
            if (!op->error) {
                if (op->token && csxx_cancelled(op->token)) op->canceled = 1;
                else if (op->sockets->stopped || listener_exiting)
                    op->error = "HTTP listener is stopped.";
                else if (op->phase != REPLY && op->sockets->draining)
                    op->error = "HTTP listener is draining.";
                else if (task_now() >= op->deadline) op->error = listener_timeout_error;
                else if (failed) op->error = "HTTP listener socket error.";
                else {
                    listener_dispatch(op, op->index < 0 || set[op->index].revents);
                    // Progress ran without the scheduler lock. Recheck the
                    // drain boundary before publishing any new request.
                    if (op->sockets->stopped) op->error = "HTTP listener is stopped.";
                    else if (op->phase != REPLY && op->sockets->draining)
                        op->error = "HTTP listener is draining.";
                }
            }
            if (op->done || op->error || op->canceled) {
                *tail = op->next;
                listener_publish(op);
            } else tail = &op->next;
        }
        unlock_pool();
        int count = 1, timeout = -1;
        listener_poll_reserve(&set, &capacity, 1);
        set[0] = (ListenerPoll){listener_loop.signal[0], LISTENER_IN, 0};
        ++turn;
        int64_t now = task_now();
        for (ListenerOp *op = active; op; op = op->next) {
            int64_t left = op->deadline - now;
            if (timeout < 0 || left < timeout) timeout = left > 0 ? (int)left : 0;
            ListenerSocket fd = op->fd;
            if (op->phase == ACCEPTING) {
                ListenerSockets *s = op->sockets;
                if (s->poll_turn == turn) {
                    op->index = s->poll_index;
                    continue;
                }
                s->poll_turn = turn;
                s->poll_index = count;
                fd = s->server;
            }
            short events = op->phase == REPLY || op->phase == CONTINUE_WRITE
                ? LISTENER_OUT : LISTENER_IN;
            if (op->ssl) {
                // TLS reads may write handshake records and vice versa.
                // Decrypted bytes already in OpenSSL need no socket event.
                if (op->want) events = op->want == TLS_WANT_WRITE ? LISTENER_OUT : LISTENER_IN;
                else if (events == LISTENER_IN && tls.SSL_pending(op->ssl)) {
                    timeout = 0;
                    op->index = -1;
                    continue;
                }
            }
            listener_poll_reserve(&set, &capacity, count + 1);
            op->index = count;
            set[count++] = (ListenerPoll){fd, events, 0};
        }
        for (IdleConnection *i = parked; i; i = i->next) {
            int64_t left = i->deadline - now;
            if (timeout < 0 || left < timeout) timeout = left > 0 ? (int)left : 0;
            i->index = -1;
            if (i->readable) continue;
            if (i->ssl && !i->want && tls.SSL_pending(i->ssl)) {
                i->readable = 1;
                timeout = 0;
                continue;
            }
            listener_poll_reserve(&set, &capacity, count + 1);
            i->index = count;
            short events = i->want == TLS_WANT_WRITE ? LISTENER_OUT : LISTENER_IN;
            set[count++] = (ListenerPoll){i->fd, events, 0};
        }
#ifdef _WIN32
        int n = WSAPoll(set, (ULONG)count, timeout);
#else
        int n = poll(set, (nfds_t)count, timeout);
#endif
        failed = n < 0 && !listener_retry();
    }
    free(set);
    return 0;
}

static void listener_submit(ListenerOp *op) {
    if (!listener_loop.started) {
        if (!listener_signals(listener_loop.signal)) FAIL("cannot initialize HTTP listener events");
#ifdef _WIN32
        listener_loop.thread = (HANDLE)_beginthreadex(NULL, 0, listener_reactor, NULL, 0, NULL);
        if (!listener_loop.thread) FAIL("cannot start HTTP listener loop");
#else
        if (pthread_create(&listener_loop.thread, NULL, listener_reactor, NULL))
            FAIL("cannot start HTTP listener loop");
#endif
        listener_loop.started = 1;
    }
    op->index = -1;
    if (listener_loop.tail) listener_loop.tail->next = op;
    else listener_loop.head = op;
    listener_loop.tail = op;
    listener_wake();
}

static void listener_shutdown(void) {
    if (!listener_loop.started) return;
    lock_pool();
    listener_wake();
    unlock_pool();
#ifdef _WIN32
    if (WaitForSingleObject(listener_loop.thread, INFINITE) != WAIT_OBJECT_0 ||
        !CloseHandle(listener_loop.thread)) FAIL("cannot join HTTP listener loop");
#else
    if (pthread_join(listener_loop.thread, NULL)) FAIL("cannot join HTTP listener loop");
#endif
    CLOSE_SOCKET(listener_loop.signal[0]);
    CLOSE_SOCKET(listener_loop.signal[1]);
#ifdef _WIN32
    WSACleanup();
#endif
}
// The launch ABI matches HttpListener.AcceptCoreAsync. Replace the incoming
// handle before publication. The retained native table contains no GC roots.
void *csxx_task_start_accept(TaskEntry entry, int32_t argc, const uint64_t *args,
                             uint64_t text_mask, int32_t result_ref) {
    if (argc != 3 || text_mask || !result_ref || !args || (int32_t)args[1] <= 0)
        FAIL("invalid HTTP accept packet");
    Listener *owner = live_listener((void *)(uintptr_t)args[0]);
    if (!owner) FAIL("invalid HTTP accept handle");
    Task *task = start_job(entry, 3, args, 0, 4, 0, 1, 1);
    if (!task) return NULL;
    Job *job = task->job;
    Listener *alias = job_allocate(job, sizeof(Listener), GC_LISTENER);
    alias->slot = LISTENER_SERVER;
    alias->class_tag = owner->class_tag;
    alias->port = owner->port;
    alias->sockets = owner->sockets;
    job->args[0] = (uintptr_t)alias;
    job->peak = job->bytes;
    ListenerOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate HTTP accept");
    op->job = job;
    op->sockets = alias->sockets;
    op->token = (CancelToken *)(uintptr_t)job->args[2];
    op->fd = NO_SOCKET;
    op->deadline = task_now() + (int32_t)args[1];
    if (job->profile && !profile_summary) {
        ListenerTrace *trace = calloc(1, sizeof *trace);
        if (!trace) FAIL("cannot allocate HTTP request profile");
        atomic_init(&trace->references, 2);
        trace->accept_id = job->profile->id;
        trace->submitted = profile_now();
        trace->capacity = op->sockets->capacity;
        trace->budget = op->sockets->body_budget;
        task->listener_trace = op->trace = trace;
    }
    lock_pool();
    ++op->sockets->references;
    op->slot = listener_slot(op->sockets);
    if (op->slot < 0) {
        op->error = "Close a pending HTTP response before accepting another.";
    } else {
        op->sockets->reserved[op->slot] = 1;
        ++op->sockets->readers;
    }
    if (op->trace) {
        op->trace->slot = op->slot;
        for (int i = 0; i < op->sockets->capacity; ++i)
            op->trace->active += op->sockets->reserved[i] || op->sockets->clients[i] != NO_SOCKET;
    }
    listener_submit(op);
    unlock_pool();
    return task;
}

void *csxx_listener_take(void *handle, void *data) {
    ListenerOp *op = running_job ? running_job->external_result : NULL;
    Listener *server = live_listener(handle);
    Array *result = data;
    if (!op || !server || op->sockets != server->sockets || !result ||
        result->length != 8 || result->stride != sizeof(Text *)) FAIL("invalid HTTP completion");
    running_job->external_result = NULL;
    Text **parts = (Text **)result->data;
    Listener *client = NULL;
    if (op->error) parts[4] = listener_text(op->error);
    else if (!op->canceled) {
        if (op->trace) op->trace->decoding = profile_now();
        parts[2] = decode_utf8(op->body ? op->body : op->headers + op->end, op->request.length, 0);
        if (!parts[2]) {
            // The decoder still owns the header and body credits. Release
            // both before another accept can reuse this client's slot.
            listener_release_buffers(op);
            listener_lock();
            listener_close_client(op->sockets, op->slot);
            listener_unlock();
            parts[4] = listener_text("Invalid UTF-8 HTTP request body.");
            if (op->trace) {
                op->trace->finished = profile_now();
                op->trace->outcome = "decode_error";
            }
        } else {
            parts[0] = listener_text(op->request.method);
            parts[1] = listener_text(op->request.target);
            parts[3] = listener_text(op->request.media);
            if (op->sockets->sessions) parts[7] = parts[0];
            if (op->request.authorization) parts[6] = listener_text(op->request.authorization);
            client = allocate(sizeof(Listener), GC_LISTENER);
            client->class_tag = server->class_tag;
            client->slot = op->slot;
            client->timeout = (int32_t)running_job->args[1];
            client->sockets = server->sockets;
            if (client->sockets->idle_ms && !op->request.close &&
                op->requests < client->sockets->max_requests) {
                client->requests = op->requests;
                parts[5] = parts[0]; // A non-null flag reuses the rooted method text.
            }
            listener_lock();
            ++client->sockets->references;
            listener_unlock();
        }
    }
    if (op->headers) listener_release_buffers(op);
    if (op->trace) {
        if (client) {
            op->trace->decoded = profile_now();
            client->trace = op->trace;
        } else listener_trace_finish(op->trace);
    }
    free(op);
    return client;
}

static uint64_t listener_finish_write(const uint64_t *args) {
    ListenerOp *op = running_job->external_result;
    running_job->external_result = NULL;
    if (op->canceled) csxx_raise(args[2], listener_text("The operation was canceled."));
    else if (op->error) csxx_raise(args[1], listener_text(op->error));
    if (op->trace) listener_trace_finish(op->trace);
    free(op);
    return 0;
}

void *csxx_listener_reply_async(void *handle, void *connection, int32_t status,
                                void *media, void *body, int32_t allow, void *token,
                                uint64_t fault, uint64_t canceled) {
    Listener *client = connection;
    Listener *owner = live_listener(handle);
    uint64_t submitted = profile ? profile_now() : 0;
    // Once admitted, every terminal path consumes the response. If denied,
    // leave the connection intact so the caller can retry or close it.
    // Validate without retaining caller-owned strings. Admit the job before
    // reserving buffer space so scheduler rejection leaves no charges.
    char headers[MEDIA_LIMIT + 256];
    int size = 0;
    if (!client || client->object.kind != GC_LISTENER || !client->requests)
        allow &= ~REUSE_RESPONSE;
    const char *error = response_headers(status, media, body, allow, headers, sizeof headers, &size);
    uint64_t args[] = {(uintptr_t)token, fault, canceled};
    Task *task = start_job(listener_finish_write, 3, args, 0, 1, 0, 0, 1);
    if (!task) return NULL;
    ListenerOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate HTTP reply");
    op->job = task->job;
    op->phase = REPLY;
    if (op->job->profile && client && client->object.kind == GC_LISTENER && client->trace) {
        op->trace = client->trace;
        client->trace = NULL;
        op->trace->reply_id = op->job->profile->id;
        op->trace->status = status;
        op->trace->reply = submitted;
    }
    op->slot = -1;
    op->fd = NO_SOCKET;
    op->token = (CancelToken *)(uintptr_t)op->job->args[0];
    Text *payload = body;
    op->request.length = payload ? payload->bytes : 0;
    int valid = owner && client && client->object.kind == GC_LISTENER &&
                client->sockets == owner->sockets && client->slot != LISTENER_SERVER;
    if (valid && !error && (!token || !csxx_cancelled(token))) {
        if (!listener_charge(client->sockets, op->request.length)) {
            op->budget_denied = 1;
            error = listener_budget_error;
        } else {
            op->charged = op->request.length;
            size_t bytes = (size_t)size + (size_t)op->charged;
            op->wire = bytes <= sizeof op->small ? op->small : malloc(bytes);
            if (!op->wire) {
                error = "Cannot allocate HTTP response buffer.";
            } else {
                if (op->trace && op->wire != op->small) op->trace->write_buffer_bytes = (int)bytes;
                op->headers = op->wire;
                op->used = size;
                memcpy(op->wire, headers, (size_t)size);
                if (op->charged) memcpy(op->wire + size, payload->data, (size_t)op->charged);
            }
        }
    }
    op->error = error;
    lock_pool();
    if (!valid) {
        op->error = "HTTP request is no longer active.";
    } else {
        op->deadline = task_now() + client->timeout;
        op->sockets = client->sockets;
        if ((allow & REUSE_RESPONSE) && op->wire) {
            // Reserve an idle slot before the first byte reaches the wire.
            // A full pool must advertise close even for concurrent writes.
            ListenerSockets *s = op->sockets;
            if (!s->draining && s->parked + s->parking < s->capacity) {
                ++s->parking;
                op->requests = client->requests;
            } else {
                op->error = response_headers(status, media, body, allow & ~REUSE_RESPONSE,
                                              op->headers, (size_t)size, &op->used);
                if (!op->error) {
                    // Only the header shrinks. Keep the body in place.
                    op->headers = op->wire + (size - op->used);
                    memmove(op->headers, op->wire, (size_t)op->used);
                }
            }
        }
        op->slot = client->slot;
        op->fd = op->sockets->clients[op->slot];
        op->sockets->clients[op->slot] = NO_SOCKET;
        if (op->sockets->sessions) {
            op->ssl = op->sockets->sessions[op->slot];
            op->sockets->sessions[op->slot] = NULL;
            if (!op->ssl) op->error = "HTTPS request is no longer active.";
        }
        op->sockets->reserved[op->slot] = 1;
        client->sockets = NULL; // Transfer the client's reference to the loop.
    }
    listener_submit(op);
    unlock_pool();
    return task;
}
