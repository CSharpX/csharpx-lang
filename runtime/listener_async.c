// Process-wide event-driven reactor for HTTP/HTTPS, SSE streaming and WebSockets.
// Uses kqueue on macOS/BSD, epoll on Linux, and WSAPoll/poll fallback elsewhere.
#if defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__NetBSD__)
#define CSXX_REACTOR_KQUEUE 1
#include <sys/event.h>
#elif defined(__linux__)
#define CSXX_REACTOR_EPOLL 1
#include <sys/epoll.h>
#endif

#ifdef _WIN32
typedef WSAPOLLFD ListenerPoll;
#define LISTENER_IN POLLRDNORM
#define LISTENER_OUT POLLWRNORM
#else
typedef struct pollfd ListenerPoll;
#define LISTENER_IN POLLIN
#define LISTENER_OUT POLLOUT
#endif

typedef enum { ACCEPTING, HEADERS, CONTINUE_WRITE, BODY, CHUNKED_BODY, REPLY, SSE_WRITE, SEND_FILE, WS_READ } ListenerPhase;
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
    int slot, index, canceled, done, requests, close_after;
    int used, end, received, sent;
    ListenerRequest request;
    ListenerHeaderList req_headers;
    ChunkDecoder chunk;
    char *headers, *body;
    long long charged;
    int budget_denied, response_bytes;
    char *wire;
    FILE *file_fp;
    char *file_buf;
    int file_buf_len, file_buf_sent;
    int64_t file_rem;
    uint8_t *ws_raw;
    int ws_raw_len, ws_raw_cap;
    uint8_t *ws_msg;
    int ws_msg_len;
    uint8_t ws_opcode;
    uint8_t ws_pong[128];
    int ws_pong_len, ws_pong_sent;
    ListenerTrace *trace;
    char small[256];
};

static struct {
    TaskThread thread;
    ListenerOp *head, *tail;
    ListenerSocket signal[2];
    int started, notified;
    char scratch[HEADER_LIMIT];
} listener_loop;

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

static int listener_ws_ensure_cap(ListenerOp *op, int need) {
    if (op->ws_raw_cap >= need) return 1;
    int next_cap = op->ws_raw_cap ? op->ws_raw_cap : 256;
    while (next_cap < need) next_cap *= 2;
    uint8_t *grown = realloc(op->ws_raw, (size_t)next_cap);
    if (!grown) {
        op->error = "Cannot allocate WebSocket buffer.";
        return 0;
    }
    op->ws_raw = grown;
    op->ws_raw_cap = next_cap;
    return 1;
}

static int listener_ws_read_until(ListenerOp *op, int target) {
    if (op->ws_raw_len >= target) return 1;
    if (!listener_ws_ensure_cap(op, target)) return 0;
    (void)listener_receive_some(op, (char *)op->ws_raw, target, &op->ws_raw_len);
    if (op->error) {
        // Peer EOF without Close frame translates cleanly to Close message.
        if (!op->ws_raw_len && !op->ws_msg_len && !strcmp(op->error, "Incomplete HTTP request.")) {
            op->error = NULL;
            op->ws_opcode = 8;
            op->close_after = 1;
            op->done = 1;
        }
        return 0;
    }
    return op->ws_raw_len >= target;
}

static void listener_ws_progress(ListenerOp *op) {
    if (op->ws_pong_len > 0) {
        int prev_sent = op->sent;
        op->sent = op->ws_pong_sent;
        int done_pong = listener_send_some(op, (const char *)op->ws_pong, op->ws_pong_len);
        op->ws_pong_sent = op->sent;
        op->sent = prev_sent;
        if (op->error || !done_pong) return;
        op->ws_pong_len = 0;
        op->ws_pong_sent = 0;
    }
    for (;;) {
        if (!listener_ws_read_until(op, 2)) return;
        uint8_t b0 = op->ws_raw[0];
        uint8_t b1 = op->ws_raw[1];
        int fin = (b0 & 0x80) != 0;
        uint8_t opcode = b0 & 0x0F;
        int masked = (b1 & 0x80) != 0;
        uint64_t len7 = b1 & 0x7F;
        int ext_len = len7 == 126 ? 2 : (len7 == 127 ? 8 : 0);
        int hdr_len = 2 + ext_len + (masked ? 4 : 0);
        if (!listener_ws_read_until(op, hdr_len)) return;
        const uint8_t *b = op->ws_raw;
        uint64_t plen = len7;
        if (len7 == 126) {
            plen = ((uint64_t)b[2] << 8) | b[3];
        } else if (len7 == 127) {
            plen = 0;
            for (int i = 0; i < 8; ++i) plen = (plen << 8) | b[2 + i];
        }
        if (plen > (uint64_t)op->sockets->max_body) {
            op->error = "WebSocket frame exceeds MaxRequestBodyBytes.";
            return;
        }
        int frame_total = hdr_len + (int)plen;
        if (!listener_ws_read_until(op, frame_total)) return;
        uint8_t mask[4] = {0};
        if (masked) memcpy(mask, op->ws_raw + 2 + ext_len, 4);
        uint8_t *payload = op->ws_raw + hdr_len;
        if (masked) {
            for (size_t i = 0; i < (size_t)plen; ++i) payload[i] ^= mask[i & 3];
        }
        if (opcode == 9) {
            if (plen <= 125) {
                op->ws_pong[0] = 0x8A;
                op->ws_pong[1] = (uint8_t)plen;
                if (plen) memcpy(op->ws_pong + 2, payload, (size_t)plen);
                op->ws_pong_len = 2 + (int)plen;
                op->ws_pong_sent = 0;
            }
            op->ws_raw_len = 0;
            if (op->ws_pong_len > 0) {
                int prev_sent = op->sent;
                op->sent = 0;
                int done_pong = listener_send_some(op, (const char *)op->ws_pong, op->ws_pong_len);
                op->ws_pong_sent = op->sent;
                op->sent = prev_sent;
                if (op->error || !done_pong) return;
                op->ws_pong_len = 0;
                op->ws_pong_sent = 0;
            }
            continue;
        }
        if (opcode == 10) {
            op->ws_raw_len = 0;
            continue;
        }
        if (opcode == 8) {
            free(op->ws_msg);
            op->ws_msg = plen ? malloc((size_t)plen) : NULL;
            if (plen && !op->ws_msg) {
                op->error = "Cannot allocate WebSocket close payload.";
                return;
            }
            if (plen) memcpy(op->ws_msg, payload, (size_t)plen);
            op->ws_msg_len = (int)plen;
            op->ws_opcode = 8;
            op->ws_raw_len = 0;
            op->close_after = 1;
            op->done = 1;
            return;
        }
        if (opcode == 1 || opcode == 2) {
            op->ws_opcode = opcode;
        } else if (opcode != 0 || !op->ws_opcode) {
            op->error = "Invalid WebSocket frame opcode.";
            return;
        }
        if ((int64_t)op->ws_msg_len + (int64_t)plen > op->sockets->max_body) {
            op->error = "WebSocket message exceeds MaxRequestBodyBytes.";
            return;
        }
        if (plen) {
            uint8_t *grown = realloc(op->ws_msg, (size_t)op->ws_msg_len + (size_t)plen);
            if (!grown) {
                op->error = "Cannot allocate WebSocket message.";
                return;
            }
            memcpy(grown + op->ws_msg_len, payload, (size_t)plen);
            op->ws_msg = grown;
            op->ws_msg_len += (int)plen;
        }
        op->ws_raw_len = 0;
        if (fin) {
            op->done = 1;
            return;
        }
    }
}

static void listener_progress(ListenerOp *op) {
    if (op->phase == SEND_FILE) {
        if (op->trace && !op->trace->writing) op->trace->writing = profile_now();
        if (op->sent < op->used) {
            if (!listener_send_some(op, op->headers, op->used)) return;
        }
        for (;;) {
            if (op->file_buf_sent < op->file_buf_len) {
                int prev = op->sent;
                op->sent = op->file_buf_sent;
                int ok = listener_send_some(op, op->file_buf, op->file_buf_len);
                int delta = op->sent - op->file_buf_sent;
                op->file_buf_sent = op->sent;
                op->sent = prev;
                if (delta > 0) op->response_bytes += delta;
                if (op->error || !ok) return;
                op->file_buf_len = 0;
                op->file_buf_sent = 0;
            }
            if (op->file_rem <= 0) {
                op->done = 1;
                return;
            }
            size_t want = op->file_rem > 65536 ? 65536 : (size_t)op->file_rem;
            size_t got = fread(op->file_buf, 1, want, op->file_fp);
            if (!got) {
                op->error = "Incomplete file read during HTTP SendFileAsync.";
                return;
            }
            op->file_rem -= (int64_t)got;
            op->file_buf_len = (int)got;
            op->file_buf_sent = 0;
        }
    }
    if (op->phase == REPLY || op->phase == SSE_WRITE) {
        if (op->trace && !op->trace->writing) op->trace->writing = profile_now();
        op->done = listener_send_some(op, op->headers, op->used + op->request.length);
        op->response_bytes = op->sent;
        return;
    }
    if (op->phase == WS_READ) {
        listener_ws_progress(op);
        return;
    }
    if (op->phase == ACCEPTING && op->fd == NO_SOCKET) {
        struct sockaddr_storage address = {0};
        ListenerLength length = sizeof address;
        op->fd = accept(op->sockets->server, (struct sockaddr *)&address, &length);
        if (op->fd == NO_SOCKET) {
            if (!listener_retry()) op->error = "Could not accept HTTP connection.";
            return;
        }
        if (!listener_peer_allowed_any(op->sockets, &address) ||
            !listener_configure(op->fd)) {
            op->error = "HTTP peer rejected or socket setup failed.";
            return;
        }
        if (op->sockets->sessions) {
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
        op->error = listener_headers_ex(op->headers, op->end, &op->request, &op->req_headers);
        if (op->error) return;
        op->received = op->used - op->end;
        if (op->request.chunked) {
            if (op->received > 0) {
                op->error = listener_chunk_feed(&op->chunk, op->sockets,
                                                op->headers + op->end, op->received,
                                                &op->budget_denied);
                if (op->error) return;
                if (op->chunk.state == CHUNK_DONE) {
                    op->body = (char *)op->chunk.out;
                    op->chunk.out = NULL;
                    op->request.length = op->chunk.out_len;
                    op->charged = op->chunk.charged;
                    op->chunk.charged = 0;
                    if (op->trace) op->trace->read_buffer_bytes += op->request.length;
                    op->done = 1;
                    return;
                }
            }
            op->phase = !op->received && op->request.expect_continue ? CONTINUE_WRITE : CHUNKED_BODY;
        } else {
            if (op->request.length > op->sockets->max_body) {
                op->error = listener_body_limit_error(op->sockets->max_body, 0);
                return;
            }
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
    }
    if (op->phase == CONTINUE_WRITE) {
        static const char interim[] = "HTTP/1.1 100 Continue\r\n\r\n";
        if (!listener_send_some(op, interim, sizeof interim - 1)) return;
        op->phase = op->request.chunked ? CHUNKED_BODY : BODY;
    }
    if (op->phase == BODY) {
        char *body = op->body ? op->body : op->headers + op->end;
        if (listener_receive_some(op, body, op->request.length, &op->received))
            op->done = op->received == op->request.length;
    }
    if (op->phase == CHUNKED_BODY) {
        int got = 0;
        if (listener_receive_some(op, listener_loop.scratch, HEADER_LIMIT, &got)) {
            op->error = listener_chunk_feed(&op->chunk, op->sockets, listener_loop.scratch, got,
                                            &op->budget_denied);
            if (!op->error && op->chunk.state == CHUNK_DONE) {
                op->body = (char *)op->chunk.out;
                op->chunk.out = NULL;
                op->request.length = op->chunk.out_len;
                op->charged = op->chunk.charged;
                op->chunk.charged = 0;
                if (op->trace) op->trace->read_buffer_bytes += op->request.length;
                op->done = 1;
            }
        }
    }
}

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
    if (!idle) return;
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

static void listener_release_buffers(ListenerOp *op) {
    char *buffer = (op->phase == REPLY || op->phase == SSE_WRITE || op->phase == SEND_FILE)
        ? op->wire : op->headers;
    if (buffer && buffer != op->small) free(buffer);
    if (op->file_fp) {
        fclose(op->file_fp);
        op->file_fp = NULL;
    }
    free(op->file_buf);
    op->file_buf = NULL;
    listener_chunk_reset(&op->chunk, op->sockets);
    free(op->body);
    free(op->ws_raw);
    if (op->error || op->canceled) {
        free(op->req_headers.data);
        op->req_headers.data = NULL;
        op->req_headers.count = 0;
        free(op->ws_msg);
        op->ws_msg = NULL;
    }
    listener_refund(op->sockets, op->charged);
    op->wire = op->headers = op->body = NULL;
    op->ws_raw = NULL;
    op->charged = 0;
}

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

static void listener_publish(ListenerOp *op) {
    ListenerSockets *sockets = op->sockets;
    int is_stream = (op->phase == SSE_WRITE || op->phase == SEND_FILE || op->phase == WS_READ);
    if (op->phase == REPLY || is_stream || op->error || op->canceled)
        listener_release_buffers(op);
    if (op->slot >= 0) {
        sockets->reserved[op->slot] = 0;
        if (op->phase == REPLY) {
            if (op->requests) --sockets->parking;
            if (op->done && !op->error && !op->canceled) listener_park(op);
        } else if (is_stream) {
            if (op->done && !op->error && !op->canceled && !op->close_after && !sockets->stopped) {
                sockets->clients[op->slot] = op->fd;
                if (op->ssl) {
                    sockets->sessions[op->slot] = op->ssl;
                    op->ssl = NULL;
                }
                op->fd = NO_SOCKET;
            }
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
        if ((op->phase == REPLY || is_stream) && op->done && !op->error && !op->canceled)
            tls.SSL_shutdown(op->ssl);
        tls.SSL_free(op->ssl);
        op->ssl = NULL;
    }
    if (op->fd != NO_SOCKET) CLOSE_SOCKET(op->fd);
    if ((op->phase == REPLY || is_stream) && sockets) listener_unref(sockets);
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

typedef struct {
#if defined(CSXX_REACTOR_KQUEUE)
    int kq;
    struct kevent *changes;
    struct kevent *events;
    int cap;
#elif defined(CSXX_REACTOR_EPOLL)
    int epfd;
    struct epoll_event *events;
    int cap;
#else
    int unused;
#endif
} ReactorMux;

static void reactor_mux_init(ReactorMux *mux) {
    memset(mux, 0, sizeof *mux);
#if defined(CSXX_REACTOR_KQUEUE)
    mux->kq = kqueue();
    if (mux->kq < 0 || fcntl(mux->kq, F_SETFD, FD_CLOEXEC) != 0)
        FAIL("cannot create kqueue reactor");
#elif defined(CSXX_REACTOR_EPOLL)
    mux->epfd = epoll_create1(EPOLL_CLOEXEC);
    if (mux->epfd < 0) FAIL("cannot create epoll reactor");
#endif
}

static void reactor_mux_destroy(ReactorMux *mux) {
#if defined(CSXX_REACTOR_KQUEUE)
    if (mux->kq >= 0) close(mux->kq);
    free(mux->changes);
    free(mux->events);
#elif defined(CSXX_REACTOR_EPOLL)
    if (mux->epfd >= 0) close(mux->epfd);
    free(mux->events);
#else
    (void)mux;
#endif
}

static int reactor_mux_wait(ReactorMux *mux, ListenerPoll *set, int count, int timeout_ms) {
#if defined(CSXX_REACTOR_KQUEUE)
    if (mux->cap < count) {
        int next = count * 2;
        struct kevent *c = realloc(mux->changes, (size_t)next * sizeof *c);
        struct kevent *e = realloc(mux->events, (size_t)next * sizeof *e);
        if (!c || !e) FAIL("cannot grow kqueue buffers");
        mux->changes = c;
        mux->events = e;
        mux->cap = next;
    }
    int nchanges = 0;
    for (int i = 0; i < count; ++i) {
        set[i].revents = 0;
        int16_t filter = (set[i].events & LISTENER_OUT) ? EVFILT_WRITE : EVFILT_READ;
        EV_SET(&mux->changes[nchanges++], (uintptr_t)set[i].fd, filter,
               EV_ADD | EV_ENABLE | EV_ONESHOT, 0, 0, (void *)(intptr_t)i);
    }
    struct timespec ts, *tsp = NULL;
    if (timeout_ms >= 0) {
        ts.tv_sec = timeout_ms / 1000;
        ts.tv_nsec = (long)(timeout_ms % 1000) * 1000000L;
        tsp = &ts;
    }
    int n = kevent(mux->kq, mux->changes, nchanges, mux->events, count, tsp);
    if (n > 0) {
        for (int i = 0; i < n; ++i) {
            int idx = (int)(intptr_t)mux->events[i].udata;
            if (idx >= 0 && idx < count) {
                if ((mux->events[i].flags & EV_ERROR) && mux->events[i].data == EBADF) continue;
                set[idx].revents = set[idx].events;
            }
        }
    }
    return n;
#elif defined(CSXX_REACTOR_EPOLL)
    if (mux->cap < count) {
        int next = count * 2;
        struct epoll_event *e = realloc(mux->events, (size_t)next * sizeof *e);
        if (!e) FAIL("cannot grow epoll buffers");
        mux->events = e;
        mux->cap = next;
    }
    for (int i = 0; i < count; ++i) {
        set[i].revents = 0;
        struct epoll_event ev = {0};
        ev.events = ((set[i].events & LISTENER_OUT) ? EPOLLOUT : EPOLLIN) | EPOLLERR | EPOLLHUP;
        ev.data.u32 = (uint32_t)i;
        if (epoll_ctl(mux->epfd, EPOLL_CTL_ADD, set[i].fd, &ev) != 0 && errno == EEXIST) {
            (void)epoll_ctl(mux->epfd, EPOLL_CTL_MOD, set[i].fd, &ev);
        }
    }
    int n = epoll_wait(mux->epfd, mux->events, count, timeout_ms);
    for (int i = 0; i < count; ++i) {
        (void)epoll_ctl(mux->epfd, EPOLL_CTL_DEL, set[i].fd, NULL);
    }
    if (n > 0) {
        for (int i = 0; i < n; ++i) {
            int idx = (int)mux->events[i].data.u32;
            if (idx >= 0 && idx < count) set[idx].revents = set[idx].events;
        }
    }
    return n;
#elif defined(_WIN32)
    return WSAPoll(set, (ULONG)count, timeout_ms);
#else
    return poll(set, (nfds_t)count, timeout_ms);
#endif
}

#ifdef _WIN32
static unsigned __stdcall listener_reactor(void *context) {
#else
static void *listener_reactor(void *context) {
#endif
    (void)context;
#ifndef _WIN32
    sigset_t blocked;
    sigemptyset(&blocked);
    sigaddset(&blocked, SIGPIPE);
    if (pthread_sigmask(SIG_BLOCK, &blocked, NULL)) FAIL("cannot block reactor SIGPIPE");
#endif
    ReactorMux mux;
    reactor_mux_init(&mux);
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
            int in_flight = (op->phase == REPLY || op->phase == SSE_WRITE ||
                             op->phase == SEND_FILE || op->phase == WS_READ);
            if (!op->error) {
                if (op->token && csxx_cancelled(op->token)) op->canceled = 1;
                else if (op->sockets->stopped || listener_exiting)
                    op->error = "HTTP listener is stopped.";
                else if (!in_flight && op->sockets->draining)
                    op->error = "HTTP listener is draining.";
                else if (task_now() >= op->deadline) op->error = listener_timeout_error;
                else if (failed) op->error = "HTTP listener socket error.";
                else {
                    listener_dispatch(op, op->index < 0 || set[op->index].revents);
                    if (op->sockets->stopped) op->error = "HTTP listener is stopped.";
                    else if (!in_flight && op->sockets->draining)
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
            short events = (op->phase == REPLY || op->phase == SSE_WRITE ||
                            op->phase == SEND_FILE || op->phase == CONTINUE_WRITE ||
                            (op->phase == WS_READ && op->ws_pong_len > 0))
                ? LISTENER_OUT : LISTENER_IN;
            if (op->ssl) {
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
        int n = reactor_mux_wait(&mux, set, count, timeout);
        failed = n < 0 && !listener_retry();
    }
    reactor_mux_destroy(&mux);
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
        const char *raw_src = op->body ? op->body : op->headers + op->end;
        parts[2] = decode_utf8(raw_src, op->request.length, 0);
        if (!parts[2] && (op->sockets->allow_binary || listener_is_binary_media(op->request.media))) {
            parts[2] = listener_text("");
        }
        if (!parts[2]) {
            free(op->req_headers.data);
            op->req_headers.data = NULL;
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
            uint8_t *raw_copy = NULL;
            if (op->request.length > 0) {
                raw_copy = malloc((size_t)op->request.length);
                if (!raw_copy) FAIL("out of memory");
                memcpy(raw_copy, raw_src, (size_t)op->request.length);
            }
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
            client->raw_body = raw_copy;
            client->raw_body_len = op->request.length;
            client->raw_headers = op->req_headers.data;
            client->raw_headers_count = op->req_headers.count;
            op->req_headers.data = NULL;
            if (client->sockets->idle_ms && !op->request.close && !op->request.ws_upgrade &&
                op->requests < client->sockets->max_requests) {
                client->requests = op->requests;
                parts[5] = parts[0];
            }
            listener_lock();
            ++client->sockets->references;
            listener_unlock();
        }
    }
    if (op->req_headers.data) {
        free(op->req_headers.data);
        op->req_headers.data = NULL;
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

typedef struct {
    int32_t kind;
    Text *text;
    Array *data;
} WsMessageBody;

static uint64_t listener_finish_ws_read(const uint64_t *args) {
    ListenerOp *op = running_job->external_result;
    running_job->external_result = NULL;
    Instance *msg = NULL;
    if (op->canceled) {
        csxx_raise(args[3], listener_text("The operation was canceled."));
    } else if (op->error) {
        csxx_raise(args[2], listener_text(op->error));
    } else {
        int32_t kind = op->ws_opcode == 8 ? 8 : (op->ws_opcode == 1 ? 1 : 2);
        Text *txt = NULL;
        if (kind == 1 && op->ws_msg_len > 0) {
            txt = decode_utf8((const char *)op->ws_msg, op->ws_msg_len, 0);
            if (!txt) {
                free(op->ws_msg);
                free(op);
                csxx_raise(args[2], listener_text("Invalid UTF-8 in WebSocket text frame."));
                return 0;
            }
        } else {
            txt = listener_text("");
        }
        Array *arr = csxx_array(op->ws_msg_len, 1, NULL);
        if (arr && op->ws_msg_len > 0) {
            memcpy(arr->data, op->ws_msg, (size_t)op->ws_msg_len);
        }
        static const int64_t ws_fields[] = {
            2,
            (int64_t)offsetof(WsMessageBody, text),
            (int64_t)offsetof(WsMessageBody, data),
        };
        msg = csxx_object((int64_t)sizeof(WsMessageBody), ws_fields, args[1]);
        if (msg) {
            WsMessageBody body = {kind, txt, arr};
            memcpy(msg->data, &body, sizeof body);
        }
    }
    free(op->ws_msg);
    free(op);
    return (uint64_t)(uintptr_t)msg;
}

void *csxx_listener_reply_async(void *handle, void *connection, int32_t status,
                                void *media, void *body, int32_t allow, void *token,
                                uint64_t fault, uint64_t canceled) {
    Listener *client = connection;
    Listener *owner = live_listener(handle);
    uint64_t submitted = profile ? profile_now() : 0;
    char headers[MEDIA_LIMIT + 256];
    int size = 0;
    if (!client || client->object.kind != GC_LISTENER || !client->requests)
        allow &= ~REUSE_RESPONSE;
    int32_t max_resp = (owner && owner->sockets) ? owner->sockets->max_response_body : PAYLOAD_LIMIT;
    const char *error = response_headers(status, media, body, allow, max_resp, headers, sizeof headers, &size);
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
            ListenerSockets *s = op->sockets;
            if (!s->draining && s->parked + s->parking < s->capacity) {
                ++s->parking;
                op->requests = client->requests;
            } else {
                op->error = response_headers(status, media, body, allow & ~REUSE_RESPONSE,
                                              s->max_response_body,
                                              op->headers, (size_t)size, &op->used);
                if (!op->error) {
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
        client->sockets = NULL;
    }
    listener_submit(op);
    unlock_pool();
    return task;
}

void *csxx_listener_reply_v2_async(void *handle, void *connection, int32_t status,
                                   void *media, void *body_arr, void *extra_hdrs, int32_t allow,
                                   void *token, uint64_t fault, uint64_t canceled) {
    Listener *client = connection;
    Listener *owner = live_listener(handle);
    Array *arr = body_arr ? array_storage(body_arr) : NULL;
    int32_t body_len = arr ? arr->length : 0;
    char headers[HEADER_LIMIT];
    int size = 0;
    if (!client || client->object.kind != GC_LISTENER || !client->requests)
        allow &= ~REUSE_RESPONSE;
    int32_t max_resp = (owner && owner->sockets) ? owner->sockets->max_response_body : PAYLOAD_LIMIT;
    const char *error = response_headers_v2(status, media, body_len, extra_hdrs, allow,
                                            max_resp, headers, sizeof headers, &size);
    uint64_t args[] = {(uintptr_t)token, fault, canceled};
    Task *task = start_job(listener_finish_write, 3, args, 0, 1, 0, 0, 1);
    if (!task) return NULL;
    ListenerOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate HTTP reply");
    op->job = task->job;
    op->phase = REPLY;
    op->slot = -1;
    op->fd = NO_SOCKET;
    op->token = (CancelToken *)(uintptr_t)op->job->args[0];
    op->request.length = body_len;
    int valid = owner && client && client->object.kind == GC_LISTENER &&
                client->sockets == owner->sockets && client->slot != LISTENER_SERVER;
    if (valid && !error && (!token || !csxx_cancelled(token))) {
        if (!listener_charge(client->sockets, body_len)) {
            op->budget_denied = 1;
            error = listener_budget_error;
        } else {
            op->charged = body_len;
            size_t total = (size_t)size + (size_t)body_len;
            op->wire = total <= sizeof op->small ? op->small : malloc(total);
            if (!op->wire) {
                error = "Cannot allocate HTTP response buffer.";
            } else {
                op->headers = op->wire;
                op->used = size;
                memcpy(op->wire, headers, (size_t)size);
                if (body_len) memcpy(op->wire + size, arr->data, (size_t)body_len);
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
            ListenerSockets *s = op->sockets;
            if (!s->draining && s->parked + s->parking < s->capacity) {
                ++s->parking;
                op->requests = client->requests;
            } else {
                op->error = response_headers_v2(status, media, body_len, extra_hdrs,
                                                allow & ~REUSE_RESPONSE, s->max_response_body,
                                                op->headers, (size_t)size, &op->used);
                if (!op->error) {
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
        client->sockets = NULL;
    }
    listener_submit(op);
    unlock_pool();
    return task;
}

void *csxx_listener_stream_chunk_async(void *handle, void *connection, void *wire_arr,
                                       int32_t close_after, void *token,
                                       uint64_t fault, uint64_t canceled) {
    Listener *client = connection;
    Listener *owner = live_listener(handle);
    Array *arr = wire_arr ? array_storage(wire_arr) : NULL;
    int32_t len = arr ? arr->length : 0;
    uint64_t args[] = {(uintptr_t)token, fault, canceled};
    Task *task = start_job(listener_finish_write, 3, args, 0, 1, 0, 0, 1);
    if (!task) return NULL;
    ListenerOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate HTTP stream write");
    op->job = task->job;
    op->phase = SSE_WRITE;
    op->close_after = close_after;
    op->slot = -1;
    op->fd = NO_SOCKET;
    op->token = (CancelToken *)(uintptr_t)op->job->args[0];
    op->request.length = len;
    int valid = owner && client && client->object.kind == GC_LISTENER &&
                client->sockets == owner->sockets && client->slot != LISTENER_SERVER;
    const char *error = NULL;
    if (valid && (!token || !csxx_cancelled(token))) {
        if (!listener_charge(client->sockets, len)) {
            op->budget_denied = 1;
            error = listener_budget_error;
        } else {
            op->charged = len;
            op->wire = (size_t)len <= sizeof op->small ? op->small : malloc((size_t)len);
            if (!op->wire) {
                error = "Cannot allocate HTTP stream buffer.";
            } else {
                op->headers = op->wire;
                op->used = 0;
                if (len) memcpy(op->wire, arr->data, (size_t)len);
            }
        }
    }
    op->error = error;
    lock_pool();
    if (valid && client->sockets->clients[client->slot] != NO_SOCKET) {
        op->deadline = task_now() + client->timeout;
        op->sockets = client->sockets;
        op->slot = client->slot;
        op->fd = op->sockets->clients[op->slot];
        op->sockets->clients[op->slot] = NO_SOCKET;
        if (!client->streaming) {
            listener_set_nodelay(op->fd);
            client->streaming = 1;
        }
        if (op->sockets->sessions) {
            op->ssl = op->sockets->sessions[op->slot];
            op->sockets->sessions[op->slot] = NULL;
            if (!op->ssl) op->error = "HTTPS stream is no longer active.";
        }
        op->sockets->reserved[op->slot] = 1;
        if (close_after) client->sockets = NULL;
        else ++op->sockets->references;
    } else if (!op->error) {
        op->error = "HTTP stream is no longer active.";
    }
    listener_submit(op);
    unlock_pool();
    return task;
}

void *csxx_listener_stream_start_async(void *handle, void *connection, void *wire_arr,
                                       void *scope, uint64_t fault, uint64_t canceled) {
    Task *task = csxx_listener_stream_chunk_async(handle, connection, wire_arr, 0, NULL, fault, canceled);
    if (task) task->owner_result = scope;
    return task;
}

void *csxx_listener_send_file_async(void *handle, void *connection, void *headers_arr,
                                    void *path_obj, int64_t file_length, void *token,
                                    uint64_t fault, uint64_t canceled) {
    Listener *client = connection;
    Listener *owner = live_listener(handle);
    Array *arr = headers_arr ? array_storage(headers_arr) : NULL;
    int32_t hdr_len = arr ? arr->length : 0;
    uint64_t args[] = {(uintptr_t)token, fault, canceled};
    Task *task = start_job(listener_finish_write, 3, args, 0, 1, 0, 0, 1);
    if (!task) return NULL;
    ListenerOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate HTTP SendFileAsync");
    op->job = task->job;
    op->phase = SEND_FILE;
    op->close_after = 1;
    op->slot = -1;
    op->fd = NO_SOCKET;
    op->token = (CancelToken *)(uintptr_t)op->job->args[0];
    int valid = owner && client && client->object.kind == GC_LISTENER &&
                client->sockets == owner->sockets && client->slot != LISTENER_SERVER;
    const char *error = NULL;
    if (valid && (!token || !csxx_cancelled(token))) {
        FILE *fp = open_binary(path_obj, 'r', 0);
        if (!fp) {
            csxx_pending = NULL;
            error = "Cannot open file for HTTP SendFileAsync.";
        } else {
            op->file_fp = fp;
            op->file_rem = file_length > 0 ? file_length : 0;
            if (op->file_rem > 0) {
                op->file_buf = malloc(65536);
                if (!op->file_buf) error = "Cannot allocate HTTP SendFileAsync buffer.";
            }
            if (!error) {
                op->wire = (size_t)hdr_len <= sizeof op->small ? op->small : malloc((size_t)hdr_len);
                if (!op->wire) {
                    error = "Cannot allocate HTTP response headers.";
                } else {
                    op->headers = op->wire;
                    op->used = hdr_len;
                    if (hdr_len) memcpy(op->wire, arr->data, (size_t)hdr_len);
                }
            }
        }
    }
    op->error = error;
    lock_pool();
    if (valid && client->sockets->clients[client->slot] != NO_SOCKET) {
        op->deadline = task_now() + client->timeout;
        op->sockets = client->sockets;
        op->slot = client->slot;
        op->fd = op->sockets->clients[client->slot];
        op->sockets->clients[op->slot] = NO_SOCKET;
        if (!client->streaming) {
            listener_set_nodelay(op->fd);
            client->streaming = 1;
        }
        if (op->sockets->sessions) {
            op->ssl = op->sockets->sessions[op->slot];
            op->sockets->sessions[op->slot] = NULL;
            if (!op->ssl) op->error = "HTTPS stream is no longer active.";
        }
        op->sockets->reserved[op->slot] = 1;
        client->sockets = NULL;
    } else if (!op->error) {
        op->error = "HTTP stream is no longer active.";
    }
    listener_submit(op);
    unlock_pool();
    return task;
}

void *csxx_listener_ws_recv_async(void *handle, void *connection, void *token,
                                  uint64_t msg_tag, uint64_t fault, uint64_t canceled) {
    Listener *client = connection;
    Listener *owner = live_listener(handle);
    uint64_t args[] = {(uintptr_t)token, msg_tag, fault, canceled};
    Task *task = start_job(listener_finish_ws_read, 4, args, 0, 1, 0, 1, 1);
    if (!task) return NULL;
    ListenerOp *op = calloc(1, sizeof *op);
    if (!op) FAIL("cannot allocate WebSocket receive");
    op->job = task->job;
    op->phase = WS_READ;
    op->slot = -1;
    op->fd = NO_SOCKET;
    op->token = (CancelToken *)(uintptr_t)op->job->args[0];
    int valid = owner && client && client->object.kind == GC_LISTENER &&
                client->sockets == owner->sockets && client->slot != LISTENER_SERVER;
    lock_pool();
    if (valid && client->sockets->clients[client->slot] != NO_SOCKET) {
        op->deadline = task_now() + client->timeout;
        op->sockets = client->sockets;
        op->slot = client->slot;
        op->fd = op->sockets->clients[op->slot];
        op->sockets->clients[op->slot] = NO_SOCKET;
        if (op->sockets->sessions) {
            op->ssl = op->sockets->sessions[op->slot];
            op->sockets->sessions[op->slot] = NULL;
            if (!op->ssl) op->error = "WebSocket TLS session is no longer active.";
        }
        op->sockets->reserved[op->slot] = 1;
        ++op->sockets->references;
    } else {
        op->error = "WebSocket connection is no longer active.";
    }
    listener_submit(op);
    unlock_pool();
    return task;
}
