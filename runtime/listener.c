// Optional System.Net server. Plain HTTP is loopback-only. Each accepted client gets a separate
// handle and keeps its own write timeout. No process-wide socket table is needed.
#include <stdatomic.h>
#ifdef _WIN32
typedef SOCKET ListenerSocket;
typedef int ListenerLength;
#define NO_SOCKET INVALID_SOCKET
#define CLOSE_SOCKET closesocket
#else
#include <fcntl.h>
#include <arpa/inet.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <signal.h>
#include <poll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
typedef int ListenerSocket;
typedef socklen_t ListenerLength;
#define NO_SOCKET (-1)
#define CLOSE_SOCKET close
#endif

enum { LISTENER_CAPACITY = 65536, LISTENER_SERVER = -1, REUSE_RESPONSE = 16, BEARER_CHALLENGE = 32 };
enum { HEADER_LIMIT = 16 * 1024, MEDIA_LIMIT = 1024, PAYLOAD_LIMIT = 8 * 1024 * 1024 };
static const uint32_t listener_address = UINT32_C(0x7f000001); // 127.0.0.1

// The table never contains managed pointers. An accept job owns a private
// server alias. The scheduler lock protects references, reservations, and
// the handoff of a socket between the reactor and a response handle.
#ifdef CSXX_TASKS
static void lock_pool(void);
static void unlock_pool(void);
static void listener_wake(void);
static void listener_shutdown(void);
static int listener_exiting;
#define listener_lock lock_pool
#define listener_unlock unlock_pool
#else
static void listener_lock(void) {}
static void listener_unlock(void) {}
#endif
typedef struct IdleConnection IdleConnection;
typedef struct {
    ListenerSocket server;
    TlsContext *tls_context;
    Tls **sessions;
    int references, stopped, readers, draining, remote;
    int plain_host, ipv6, allow_binary;
    int capacity, cursor, idle_ms, max_requests, max_body, max_response_body;
    long long body_budget;
    atomic_llong buffered, peak_buffered;
    unsigned char *reserved;
#ifdef CSXX_TASKS
    int parked, parking;
    // Only the reactor reads or writes these fields.
    uint64_t poll_turn;
    int poll_index, drained, prefer_new;
    IdleConnection *readable;
#endif
    ListenerSocket clients[];
} ListenerSockets;

#ifdef CSXX_TASKS
// An async accept and its response span several distinct job heaps. Keep
// only scalar observations here. The task observing the result and the
// transport each hold one reference, and can be discarded in either order.
typedef struct {
    atomic_int references;
    size_t accept_id, reply_id;
    uint64_t submitted, accepted, read_end, decoding, decoded, delivered;
    uint64_t reply, writing, finished;
    int capacity, active, slot, request_number, status, sent, parked;
    long long budget, peak;
    int read_buffer_bytes, write_buffer_bytes;
    const char *delivery, *outcome;
} ListenerTrace;

static void listener_trace_release(ListenerTrace *trace) {
    if (atomic_fetch_sub_explicit(&trace->references, 1, memory_order_acq_rel) == 1)
        free(trace);
}

// The response is still private until its owner first consumes the
// context. A collector can adopt the task early without consuming it.
static void listener_deliver(ListenerTrace **pending_trace, const char *kind) {
    ListenerTrace *trace = *pending_trace;
    *pending_trace = NULL;
    trace->delivered = profile_now();
    trace->delivery = kind;
    listener_trace_release(trace);
}

static void listener_trace_field(const char *name, uint64_t value) {
    fprintf(profile_log, "\"%s\":", name);
    if (value) fprintf(profile_log, "%" PRIu64, value);
    else fputs("null", profile_log);
    fputc(',', profile_log);
}

// Only the completion worker or the owner writes the record. Never do
// file I/O on the reactor or while holding the scheduler lock.
static void listener_trace_finish(ListenerTrace *trace) {
    CSXX_LOCK(profile_log);
    profile_event("listener", trace->accept_id);
    listener_trace_field("submitted_ns", trace->submitted);
    listener_trace_field("accepted_ns", trace->accepted);
    listener_trace_field("read_completed_ns", trace->read_end);
    listener_trace_field("decode_started_ns", trace->decoding);
    listener_trace_field("decoded_ns", trace->decoded);
    listener_trace_field("delivered_ns", trace->delivered);
    listener_trace_field("reply_submitted_ns", trace->reply);
    listener_trace_field("write_started_ns", trace->writing);
    listener_trace_field("finished_ns", trace->finished);
    listener_trace_field("reply_heap_id", trace->reply_id);
    fprintf(profile_log,
            "\"delivery\":\"%s\",\"outcome\":\"%s\",\"capacity\":%d,\"active_slots\":%d,"
            "\"slot\":%d,\"request_number\":%d,\"parked\":%s,\"status\":%d,"
            "\"response_bytes\":%d,\"body_budget\":%lld,\"peak_buffered\":%lld,"
            "\"read_buffer_bytes\":%d,\"write_buffer_bytes\":%d}",
            trace->delivery ? trace->delivery : "none", trace->outcome,
            trace->capacity, trace->active, trace->slot, trace->request_number,
            trace->parked ? "true" : "false", trace->status, trace->sent,
            trace->budget, trace->peak, trace->read_buffer_bytes, trace->write_buffer_bytes);
    CSXX_UNLOCK(profile_log);
    listener_trace_release(trace);
}
#endif

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    ListenerSockets *sockets;
    int32_t slot, port, timeout, requests, streaming;
    uint8_t *raw_body;
    int32_t raw_body_len;
    char *raw_headers;
    int32_t raw_headers_count;
#ifdef CSXX_TASKS
    ListenerTrace *trace;
#endif
} Listener;

_Static_assert(offsetof(Listener, class_tag) == offsetof(Instance, class_tag) &&
               offsetof(Listener, sockets) == offsetof(Instance, data),
               "listener handle ABI mismatch");

static Listener *live_listener(void *handle) {
    Object *object = handle;
    if (!object || object->kind != GC_LISTENER) return NULL;
    Listener *listener = handle;
    return listener->sockets && listener->slot == LISTENER_SERVER ? listener : NULL;
}

// Header space is budgeted up front so a large upload cannot prevent
// another reserved slot from reading a health check. Charge declared
// lengths even when all request bytes arrived in the header buffer.
// The reactor, a decoder and a reply submitter may own distinct credits.
static const char listener_budget_error[] = "HTTP body exceeds available MaxBufferedBytes.";
static const char listener_timeout_error[] = "HTTP listener timed out.";

static int listener_charge(ListenerSockets *s, long long size) {
    if (!size) return 1;
    long long used = atomic_load_explicit(&s->buffered, memory_order_relaxed);
    do {
        if (size > s->body_budget - used) return 0;
    } while (!atomic_compare_exchange_weak_explicit(&s->buffered, &used, used + size,
                                                       memory_order_relaxed, memory_order_relaxed));
    if (profile_log) {
        long long peak = atomic_load_explicit(&s->peak_buffered, memory_order_relaxed);
        while (peak < used + size &&
               !atomic_compare_exchange_weak_explicit(&s->peak_buffered, &peak, used + size,
                                                       memory_order_relaxed, memory_order_relaxed)) {}
    }
    return 1;
}

static void listener_refund(ListenerSockets *s, long long size) {
    if (size && atomic_fetch_sub_explicit(&s->buffered, size, memory_order_relaxed) < size)
        FAIL("unbalanced HTTP buffer reservation");
}

static Listener *listener_new(ListenerSocket server, int32_t port, uint64_t tag,
                              int capacity, int idle_ms, int max_requests, int max_body,
                              int max_response_body, long long max_buffered) {
    Listener *owner = allocate(sizeof(Listener), GC_LISTENER);
    owner->class_tag = tag;
    owner->port = port;
    owner->slot = LISTENER_SERVER;
    owner->sockets = calloc(1, sizeof(ListenerSockets) +
                            (size_t)capacity * (sizeof(ListenerSocket) + 1));
    if (!owner->sockets) FAIL("out of memory");
    owner->sockets->server = server;
    owner->sockets->references = 1;
    owner->sockets->capacity = capacity;
    owner->sockets->max_body = max_body;
    owner->sockets->max_response_body = max_response_body;
    owner->sockets->body_budget = max_buffered - (long long)capacity * HEADER_LIMIT;
    atomic_init(&owner->sockets->buffered, 0);
    atomic_init(&owner->sockets->peak_buffered, 0);
    owner->sockets->idle_ms = idle_ms;
    owner->sockets->max_requests = max_requests;
    owner->sockets->reserved = (unsigned char *)(owner->sockets->clients + capacity);
    for (int i = 0; i < capacity; ++i) owner->sockets->clients[i] = NO_SOCKET;
    return owner;
}

static Listener *listener_attach(Listener *owner, int slot, ListenerSocket fd, int32_t timeout) {
    Listener *client = allocate(sizeof(Listener), GC_LISTENER);
    client->class_tag = owner->class_tag;
    client->sockets = owner->sockets;
    client->slot = slot;
    client->timeout = timeout;
    listener_lock();
    ++client->sockets->references;
    client->sockets->clients[slot] = fd;
    listener_unlock();
    return client;
}

static int listener_configure(ListenerSocket fd) {
#ifdef _WIN32
    u_long enabled = 1;
    return !ioctlsocket(fd, FIONBIO, &enabled) &&
           SetHandleInformation((HANDLE)fd, HANDLE_FLAG_INHERIT, 0);
#else
#ifdef SO_NOSIGPIPE
    // OpenSSL writes through its socket BIO. Suppress SIGPIPE on the
    // socket itself even if a peer leaves while the response is draining.
    int yes = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof yes)) return 0;
#endif
    int flags = fcntl(fd, F_GETFL);
    return flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 &&
           fcntl(fd, F_SETFD, FD_CLOEXEC) == 0;
#endif
}

// Explicit bind addresses are accepted only for TLS. Literal IPv4 avoids
// DNS and keeps the implicit HTTP and HTTPS endpoints on loopback.
static int listener_bind_address(Text *host, struct in_addr *ip) {
    if (!host) {
        ip->s_addr = htonl(listener_address);
        return 1;
    }
    if (!host->bytes || host->bytes > 15 || !c_string(host)) return 0;
#ifdef _WIN32
    return InetPtonA(AF_INET, host->data, ip) == 1;
#else
    return inet_pton(AF_INET, host->data, ip) == 1;
#endif
}

static int listener_peer_allowed(const ListenerSockets *s, const struct sockaddr_in *peer) {
    return peer->sin_family == AF_INET &&
           (peer->sin_addr.s_addr == htonl(listener_address) || (s->remote && s->sessions));
}

static int listener_peer_allowed_any(const ListenerSockets *s, const struct sockaddr_storage *peer) {
    if (!s->plain_host && !s->ipv6) {
        return listener_peer_allowed(s, (const struct sockaddr_in *)peer);
    }
    if (s->remote) {
        return peer->ss_family == AF_INET || peer->ss_family == AF_INET6;
    }
    if (peer->ss_family == AF_INET) {
        const struct sockaddr_in *p4 = (const struct sockaddr_in *)peer;
        return p4->sin_addr.s_addr == htonl(listener_address);
    }
    if (peer->ss_family == AF_INET6) {
        const struct sockaddr_in6 *p6 = (const struct sockaddr_in6 *)peer;
        if (IN6_IS_ADDR_LOOPBACK(&p6->sin6_addr)) return 1;
        if (IN6_IS_ADDR_V4MAPPED(&p6->sin6_addr)) {
            uint32_t v4;
            memcpy(&v4, &p6->sin6_addr.s6_addr[12], 4);
            return v4 == htonl(listener_address);
        }
    }
    return 0;
}

static void listener_set_nodelay(ListenerSocket fd) {
    int one = 1;
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, sizeof one);
}

static TlsContext *listener_context(Text *chain, Text *key) {
    listener_lock();
    int loaded = tls_load();
    listener_unlock();
    return loaded ? tls_context(chain, key) : NULL;
}

static void *listener_open_v1(int32_t port, int32_t capacity, int32_t idle_ms, int32_t max_requests,
                              int32_t max_body, int32_t max_response_body, int64_t max_buffered,
                              int32_t backlog, void *host, void *chain, void *key,
                              int64_t handle_class_tag) {
    if (port < 0 || port > 65535 || capacity < 1 || capacity > LISTENER_CAPACITY ||
        idle_ms < 0 || max_requests < 1 || max_body < 0 || max_response_body < 0 ||
        max_buffered < (int64_t)capacity * HEADER_LIMIT || backlog < 0 || backlog > 65535)
        return NULL;
    if ((host && !chain) || (!chain && key)) return NULL;
    TlsContext *ctx = chain ? listener_context(chain, key) : NULL;
    if (chain && !ctx) return NULL;
    if (!backlog) backlog = capacity < 16 ? 16 : capacity;
#ifdef _WIN32
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data)) {
        if (ctx) tls.SSL_CTX_free(ctx);
        return NULL;
    }
#endif
    ListenerSocket fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    struct sockaddr_in address = {0};
    address.sin_family = AF_INET;
    address.sin_port = htons((uint16_t)port);
    if (!listener_bind_address(host, &address.sin_addr)) goto fail;
    ListenerLength length = sizeof address;
    if (fd == NO_SOCKET || !listener_configure(fd)) goto fail;
#ifdef _WIN32
    int exclusive = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&exclusive,
                   sizeof exclusive)) goto fail;
#endif
    if (bind(fd, (struct sockaddr *)&address, sizeof address) || listen(fd, backlog) ||
        getsockname(fd, (struct sockaddr *)&address, &length)) goto fail;
    Listener *owner = listener_new(fd, ntohs(address.sin_port), (uint64_t)handle_class_tag,
                                   capacity, idle_ms, max_requests, max_body,
                                   max_response_body, (long long)max_buffered);
    ListenerSockets *s = owner->sockets;
    s->remote = address.sin_addr.s_addr != htonl(listener_address);
    if (ctx) {
        s->sessions = calloc((size_t)capacity, sizeof *s->sessions);
        if (!s->sessions) FAIL("cannot allocate TLS session table");
        s->tls_context = ctx;
    }
    return owner;

fail:
    if (ctx) tls.SSL_CTX_free(ctx);
    if (fd != NO_SOCKET) CLOSE_SOCKET(fd);
#ifdef _WIN32
    WSACleanup();
#endif
    return NULL;
}

void *csxx_listen(int32_t port, int32_t capacity, int32_t idle_ms, int32_t max_requests,
                  int32_t max_body, int32_t max_buffered, int32_t backlog,
                  void *host, void *chain, void *key, int64_t handle_class_tag) {
    return listener_open_v1(port, capacity, idle_ms, max_requests, max_body, PAYLOAD_LIMIT,
                            (int64_t)max_buffered, backlog, host, chain, key, handle_class_tag);
}

void *csxx_listen_v2(int32_t port, int32_t capacity, int32_t idle_ms, int32_t max_requests,
                     int32_t max_body, int32_t max_response_body, int64_t max_buffered,
                     int32_t backlog, int32_t flags,
                     void *host_obj, void *chain, void *key, int64_t handle_class_tag) {
    Text *host = host_obj;
    int allow_binary = (flags & 1) != 0;
    int plain_host = (flags & 2) != 0;
    int allow_ipv6 = plain_host || ((flags & 4) != 0);
    if (!plain_host && !allow_ipv6 && !allow_binary) {
        return listener_open_v1(port, capacity, idle_ms, max_requests, max_body, max_response_body,
                                max_buffered, backlog, host_obj, chain, key, handle_class_tag);
    }
    if (port < 0 || port > 65535 || capacity < 1 || capacity > LISTENER_CAPACITY ||
        idle_ms < 0 || max_requests < 1 || max_body < 0 || max_response_body < 0 ||
        max_buffered < (int64_t)capacity * HEADER_LIMIT ||
        backlog < 0 || backlog > 65535) return NULL;
    if (!chain && key) return NULL;
    if (host && (!host->bytes || host->bytes > 63 || !c_string(host))) return NULL;
    TlsContext *ctx = chain ? listener_context(chain, key) : NULL;
    if (chain && !ctx) return NULL;
    if (!backlog) backlog = capacity < 16 ? 16 : capacity;
#ifdef _WIN32
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa)) {
        if (ctx) tls.SSL_CTX_free(ctx);
        return NULL;
    }
#endif
    char clean_host[64] = "127.0.0.1";
    if (host) {
        const char *src = host->data;
        size_t len = (size_t)host->bytes;
        if (len >= 2 && src[0] == '[' && src[len - 1] == ']') {
            src += 1;
            len -= 2;
        }
        if (!len || len >= sizeof clean_host) {
            if (ctx) tls.SSL_CTX_free(ctx);
            return NULL;
        }
        memcpy(clean_host, src, len);
        clean_host[len] = '\0';
    }
    struct sockaddr_storage storage = {0};
    ListenerLength addr_len = 0;
    int family = AF_INET;
    int is_remote = 0;
    struct in_addr ip4;
    struct in6_addr ip6;
#ifdef _WIN32
    int ok4 = InetPtonA(AF_INET, clean_host, &ip4) == 1;
    int ok6 = !ok4 && allow_ipv6 && InetPtonA(AF_INET6, clean_host, &ip6) == 1;
#else
    int ok4 = inet_pton(AF_INET, clean_host, &ip4) == 1;
    int ok6 = !ok4 && allow_ipv6 && inet_pton(AF_INET6, clean_host, &ip6) == 1;
#endif
    ListenerSocket fd = NO_SOCKET;
    if (ok4) {
        family = AF_INET;
        struct sockaddr_in *a4 = (struct sockaddr_in *)&storage;
        a4->sin_family = AF_INET;
        a4->sin_port = htons((uint16_t)port);
        a4->sin_addr = ip4;
        addr_len = sizeof(*a4);
        is_remote = ip4.s_addr != htonl(listener_address);
    } else if (ok6) {
        family = AF_INET6;
        struct sockaddr_in6 *a6 = (struct sockaddr_in6 *)&storage;
        a6->sin6_family = AF_INET6;
        a6->sin6_port = htons((uint16_t)port);
        a6->sin6_addr = ip6;
        addr_len = sizeof(*a6);
        is_remote = !IN6_IS_ADDR_LOOPBACK(&ip6);
    } else {
        goto fail_v2;
    }
    fd = socket(family, SOCK_STREAM, IPPROTO_TCP);
    if (fd == NO_SOCKET || !listener_configure(fd)) goto fail_v2;
    if (family == AF_INET6) {
        int v6only = is_remote ? 0 : 1;
        (void)setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, (const char *)&v6only, sizeof v6only);
    }
#ifdef _WIN32
    int exclusive = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&exclusive, sizeof exclusive))
        goto fail_v2;
#else
    if (is_remote && port != 0) {
        int reuse = 1;
        (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof reuse);
    }
#endif
    if (bind(fd, (struct sockaddr *)&storage, addr_len) || listen(fd, backlog) ||
        getsockname(fd, (struct sockaddr *)&storage, &addr_len)) goto fail_v2;
    int bound_port = family == AF_INET
        ? ntohs(((struct sockaddr_in *)&storage)->sin_port)
        : ntohs(((struct sockaddr_in6 *)&storage)->sin6_port);
    Listener *owner = listener_new(fd, bound_port, (uint64_t)handle_class_tag,
                                   capacity, idle_ms, max_requests, max_body,
                                   max_response_body, (long long)max_buffered);
    ListenerSockets *s = owner->sockets;
    s->remote = is_remote;
    s->plain_host = plain_host;
    s->ipv6 = family == AF_INET6;
    s->allow_binary = allow_binary;
    if (ctx) {
        s->sessions = calloc((size_t)capacity, sizeof *s->sessions);
        if (!s->sessions) FAIL("cannot allocate TLS session table");
        s->tls_context = ctx;
    }
    return owner;

fail_v2:
    if (ctx) tls.SSL_CTX_free(ctx);
    if (fd != NO_SOCKET) CLOSE_SOCKET(fd);
#ifdef _WIN32
    WSACleanup();
#endif
    return NULL;
}

int32_t csxx_listener_tls(void *handle, void *chain, void *key) {
    Listener *listener = live_listener(handle);
    if (!listener || !listener->sockets->sessions) return 0;
    ListenerSockets *s = listener->sockets;
    // Parse the whole replacement off the scheduler lock. A failed
    // rotation leaves both the active context and live sessions alone.
    TlsContext *ctx = listener_context(chain, key);
    if (!ctx) return 0;
    listener_lock();
    if (s->stopped || s->draining) {
        listener_unlock();
        tls.SSL_CTX_free(ctx);
        return 0;
    }
    TlsContext *old = s->tls_context;
    s->tls_context = ctx;
    listener_unlock();
    tls.SSL_CTX_free(old);
    return 1;
}

int32_t csxx_listener_port(void *handle) {
    Listener *listener = live_listener(handle);
    return listener ? listener->port : 0;
}

static void listener_close_client(ListenerSockets *sockets, int slot) {
    ListenerSocket fd = sockets->clients[slot];
    if (sockets->sessions && sockets->sessions[slot]) {
        tls.SSL_free(sockets->sessions[slot]);
        sockets->sessions[slot] = NULL;
    }
    if (fd != NO_SOCKET) CLOSE_SOCKET(fd);
    sockets->clients[slot] = NO_SOCKET;
}

// Called under the scheduler lock. An in-progress accept still polls the
// listening descriptor. The last such operation closes it after Stop.
static void listener_stop_accepting(ListenerSockets *sockets) {
    sockets->draining = 1;
    if (!sockets->readers && sockets->server != NO_SOCKET) {
        CLOSE_SOCKET(sockets->server);
        sockets->server = NO_SOCKET;
    }
}

void csxx_listener_drain(void *handle) {
    Listener *owner = live_listener(handle);
    if (!owner) return;
    listener_lock();
    listener_stop_accepting(owner->sockets);
#ifdef CSXX_TASKS
    listener_wake();
#endif
    listener_unlock();
}

static void listener_stop_sockets(ListenerSockets *sockets) {
    sockets->stopped = 1;
    listener_stop_accepting(sockets);
    for (int i = 0; i < sockets->capacity; ++i) listener_close_client(sockets, i);
}

static void listener_unref(ListenerSockets *sockets) {
    --sockets->references;
#ifdef CSXX_TASKS
    // Idle entries cannot outlive the last real handle indefinitely.
    if (sockets->parked && sockets->references == sockets->parked) listener_wake();
#endif
    if (!sockets->references) {
        if (atomic_load_explicit(&sockets->buffered, memory_order_relaxed))
            FAIL("unreleased HTTP buffer reservation");
        listener_stop_sockets(sockets);
#ifdef _WIN32
        WSACleanup();
#endif
        if (sockets->tls_context) tls.SSL_CTX_free(sockets->tls_context);
        free(sockets->sessions);
        free(sockets);
    }
}

static void listener_drop(void *handle, int stop) {
    Listener *listener = handle;
    if (!listener || listener->object.kind != GC_LISTENER) return;
    if (listener->raw_body) {
        free(listener->raw_body);
        listener->raw_body = NULL;
        listener->raw_body_len = 0;
    }
    if (listener->raw_headers) {
        free(listener->raw_headers);
        listener->raw_headers = NULL;
        listener->raw_headers_count = 0;
    }
    if (!listener->sockets) return;
    ListenerSockets *sockets = listener->sockets;
    listener->sockets = NULL;
    listener_lock();
#ifdef CSXX_TASKS
    ListenerTrace *trace = listener->trace;
    if (trace) {
        trace->outcome = sockets->stopped ? "stopped" : "abandoned";
        trace->peak = atomic_load_explicit(&sockets->peak_buffered, memory_order_relaxed);
        trace->finished = profile_now();
        listener->trace = NULL;
    }
#endif
    if (listener->slot != LISTENER_SERVER) {
        listener_close_client(sockets, listener->slot);
    } else if (stop) {
        listener_stop_sockets(sockets);
#ifdef CSXX_TASKS
        listener_wake();
#endif
    }
    listener_unref(sockets);
    listener_unlock();
#ifdef CSXX_TASKS
    if (trace) listener_trace_finish(trace);
#endif
}

static void listener_release(void *handle) {
    listener_drop(handle, 0);
}

void csxx_listener_stop(void *handle) {
    listener_drop(handle, 1);
}

// Explicitly installed, process-wide shutdown notification. Signal handlers
// only publish a sticky bit. The application decides when and how to drain.
#ifdef _WIN32
static volatile LONG listener_requested;
static BOOL WINAPI listener_interrupt(DWORD kind) {
    if (kind != CTRL_C_EVENT && kind != CTRL_BREAK_EVENT) return FALSE;
    InterlockedExchange(&listener_requested, 1);
    return TRUE;
}
#else
_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "shutdown requires lock-free signal storage");
static atomic_int listener_requested;
static void listener_interrupt(int kind) {
    (void)kind;
    atomic_store_explicit(&listener_requested, 1, memory_order_relaxed);
}
#endif

int32_t csxx_listener_signal(int32_t install) {
    if (install) {
        static int enabled;
        listener_lock();
        if (!enabled) {
#ifdef _WIN32
            enabled = SetConsoleCtrlHandler(listener_interrupt, TRUE) != 0;
#else
            struct sigaction action = {0}, old;
            action.sa_handler = listener_interrupt;
            action.sa_flags = SA_RESTART;
            sigemptyset(&action.sa_mask);
            if (!sigaction(SIGINT, &action, &old)) {
                if (!sigaction(SIGTERM, &action, NULL)) enabled = 1;
                else sigaction(SIGINT, &old, NULL);
            }
#endif
        }
        int result = enabled;
        listener_unlock();
        return result;
    }
#ifdef _WIN32
    return InterlockedCompareExchange(&listener_requested, 0, 0) != 0;
#else
    return atomic_load_explicit(&listener_requested, memory_order_relaxed);
#endif
}

int32_t csxx_listener_buffered(void *handle) {
    Listener *owner = live_listener(handle);
    if (!owner) return 0;
    long long val = atomic_load_explicit(&owner->sockets->buffered, memory_order_relaxed);
    return val > INT32_MAX ? INT32_MAX : (int32_t)val;
}

static int listener_slot(ListenerSockets *sockets) {
    // A rolling cursor avoids a quadratic scan when admitting a large batch.
    for (int i = 0; i < sockets->capacity; ++i) {
        int slot = sockets->cursor++;
        if (sockets->cursor == sockets->capacity) sockets->cursor = 0;
        if (!sockets->reserved[slot] && sockets->clients[slot] == NO_SOCKET) return slot;
    }
    return -1;
}

// Use one monotonic deadline for the whole operation, including retries,
// partial transfers and a peer sending headers one byte at a time.
static int64_t listener_now(void) {
#ifdef _WIN32
    return csxx_timestamp() / 1000000;
#else
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) FAIL("cannot read monotonic clock");
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
#endif
}

static int listener_retry(void) {
#ifdef _WIN32
    int error = WSAGetLastError();
    return error == WSAEINTR || error == WSAEWOULDBLOCK;
#else
    return errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK;
#endif
}

static const char *listener_wait(ListenerSocket fd, int writing, int64_t deadline) {
    for (;;) {
        int64_t remaining = deadline - listener_now();
        if (remaining <= 0) return listener_timeout_error;
#ifdef _WIN32
        WSAPOLLFD item = {fd, writing ? POLLWRNORM : POLLRDNORM, 0};
        int ready = WSAPoll(&item, 1, (int)remaining);
#else
        struct pollfd item = {fd, writing ? POLLOUT : POLLIN, 0};
        int ready = poll(&item, 1, (int)remaining);
#endif
        if (ready > 0) return NULL;
        if (ready < 0 && !listener_retry()) return "HTTP listener socket error.";
    }
}

static const char *listener_read(ListenerSocket fd, char *dest, int size, int *received,
                                 int64_t deadline) {
    for (;;) {
        const char *error = listener_wait(fd, 0, deadline);
        if (error) return error;
        int count = (int)recv(fd, dest, size, 0);
        if (count > 0) {
            *received += count;
            return NULL;
        }
        if (!count || !listener_retry()) return "Incomplete HTTP request.";
    }
}

static const char *listener_write_counted(ListenerSocket fd, const char *src, int size,
                                          int64_t deadline, int *sent) {
    while (size > 0) {
        const char *error = listener_wait(fd, 1, deadline);
        if (error) return error;
#ifdef _WIN32
        int count = send(fd, src, size, 0);
#else
        int count = (int)send(fd, src, (size_t)size, MSG_NOSIGNAL);
#endif
        if (count > 0) {
            if (sent) *sent += count;
            src += count;
            size -= count;
        } else if (!count || !listener_retry()) {
            return "Could not write HTTP response.";
        }
    }
    return NULL;
}

static const char *listener_write(ListenerSocket fd, const char *src, int size, int64_t deadline) {
    return listener_write_counted(fd, src, size, deadline, NULL);
}

// Headers are parsed in place. The body is a separate length-delimited byte
// range so an embedded NUL there is valid and survives UTF-8 conversion.
typedef struct {
    const char *method, *target, *media, *authorization;
    int length, expect_continue, close, ws_upgrade, chunked;
} ListenerRequest;

typedef enum {
    CHUNK_SIZE = 0,
    CHUNK_EXT,
    CHUNK_SIZE_LF,
    CHUNK_DATA,
    CHUNK_DATA_CR,
    CHUNK_DATA_LF,
    CHUNK_TRAILER_LINE,
    CHUNK_TRAILER_LF,
    CHUNK_FINAL_LF,
    CHUNK_DONE
} ChunkState;

typedef struct {
    ChunkState state;
    int64_t chunk_rem;
    int hex_digits;
    int ext_len;
    int trailer_line_len;
    int trailer_total;
    uint8_t *out;
    int32_t out_len, out_cap;
    long long charged;
} ChunkDecoder;

static void listener_chunk_reset(ChunkDecoder *d, ListenerSockets *sockets) {
    if (d->out) {
        free(d->out);
        d->out = NULL;
    }
    if (d->charged && sockets) {
        listener_refund(sockets, d->charged);
        d->charged = 0;
    }
    d->out_len = 0;
    d->out_cap = 0;
}

static int listener_chunk_reserve(ChunkDecoder *d, int32_t need, int32_t max_body) {
    if (d->out_cap >= need) return 1;
    int64_t next = d->out_cap ? (int64_t)d->out_cap * 2 : 16384;
    while (next < need) next *= 2;
    if (next > max_body) next = max_body;
    if (next < need) next = need;
    uint8_t *grown = realloc(d->out, (size_t)next);
    if (!grown) return 0;
    d->out = grown;
    d->out_cap = (int32_t)next;
    return 1;
}

static const char *listener_body_limit_error(int32_t limit, int is_response) {
    if (is_response) {
        return limit == PAYLOAD_LIMIT
            ? "HTTP response body exceeds 8 MiB."
            : "HTTP response body exceeds MaxResponseBodyBytes.";
    }
    return limit == PAYLOAD_LIMIT
        ? "HTTP request body exceeds 8 MiB."
        : "HTTP body exceeds MaxRequestBodyBytes.";
}

static const char *listener_chunk_feed(ChunkDecoder *d, ListenerSockets *sockets,
                                       const char *src, int src_len, int *budget_denied) {
    const char *bad_chunk = "Invalid HTTP chunked encoding.";
    int pos = 0;
    while (pos < src_len) {
        unsigned char c = (unsigned char)src[pos];
        switch (d->state) {
            case CHUNK_SIZE: {
                int val = -1;
                if (c >= '0' && c <= '9') val = c - '0';
                else if (c >= 'a' && c <= 'f') val = 10 + (c - 'a');
                else if (c >= 'A' && c <= 'F') val = 10 + (c - 'A');
                if (val >= 0) {
                    if (++d->hex_digits > 8 || d->chunk_rem > ((int64_t)sockets->max_body - val) / 16)
                        return listener_body_limit_error(sockets->max_body, 0);
                    d->chunk_rem = d->chunk_rem * 16 + val;
                    ++pos;
                } else if (c == ';') {
                    if (!d->hex_digits) return bad_chunk;
                    d->ext_len = 0;
                    d->state = CHUNK_EXT;
                    ++pos;
                } else if (c == '\r') {
                    if (!d->hex_digits) return bad_chunk;
                    d->state = CHUNK_SIZE_LF;
                    ++pos;
                } else {
                    return bad_chunk;
                }
                break;
            }
            case CHUNK_EXT:
                if (c == '\r') {
                    d->state = CHUNK_SIZE_LF;
                } else if (c == '\t' || (c >= 32 && c <= 126)) {
                    if (++d->ext_len > 1024) return bad_chunk;
                } else {
                    return bad_chunk;
                }
                ++pos;
                break;
            case CHUNK_SIZE_LF:
                if (c != '\n') return bad_chunk;
                ++pos;
                if (d->chunk_rem == 0) {
                    d->trailer_line_len = 0;
                    d->trailer_total = 0;
                    d->state = CHUNK_TRAILER_LINE;
                } else {
                    if ((int64_t)d->out_len + d->chunk_rem > (int64_t)sockets->max_body)
                        return listener_body_limit_error(sockets->max_body, 0);
                    if (!listener_charge(sockets, (long long)d->chunk_rem)) {
                        if (budget_denied) *budget_denied = 1;
                        return listener_budget_error;
                    }
                    d->charged += (long long)d->chunk_rem;
                    if (!listener_chunk_reserve(d, d->out_len + (int32_t)d->chunk_rem, sockets->max_body))
                        return "Cannot allocate HTTP request body.";
                    d->state = CHUNK_DATA;
                }
                break;
            case CHUNK_DATA: {
                int avail = src_len - pos;
                int take = (int64_t)avail < d->chunk_rem ? avail : (int)d->chunk_rem;
                memcpy(d->out + d->out_len, src + pos, (size_t)take);
                d->out_len += take;
                d->chunk_rem -= take;
                pos += take;
                if (d->chunk_rem == 0) d->state = CHUNK_DATA_CR;
                break;
            }
            case CHUNK_DATA_CR:
                if (c != '\r') return bad_chunk;
                d->state = CHUNK_DATA_LF;
                ++pos;
                break;
            case CHUNK_DATA_LF:
                if (c != '\n') return bad_chunk;
                d->hex_digits = 0;
                d->chunk_rem = 0;
                d->state = CHUNK_SIZE;
                ++pos;
                break;
            case CHUNK_TRAILER_LINE:
                if (c == '\r') {
                    d->state = d->trailer_line_len == 0 ? CHUNK_FINAL_LF : CHUNK_TRAILER_LF;
                } else if (c == '\t' || (c >= 32 && c <= 126)) {
                    ++d->trailer_line_len;
                    if (++d->trailer_total > HEADER_LIMIT) return "HTTP trailers exceed 16 KiB.";
                } else {
                    return bad_chunk;
                }
                ++pos;
                break;
            case CHUNK_TRAILER_LF:
                if (c != '\n') return bad_chunk;
                d->trailer_line_len = 0;
                d->state = CHUNK_TRAILER_LINE;
                ++pos;
                break;
            case CHUNK_FINAL_LF:
                if (c != '\n') return bad_chunk;
                d->state = CHUNK_DONE;
                ++pos;
                break;
            case CHUNK_DONE:
                return "Unexpected bytes after HTTP request.";
        }
    }
    return NULL;
}

typedef struct {
    char *data;
    int len, cap, count;
} ListenerHeaderList;

static int listener_header_push(ListenerHeaderList *list, const char *key, const char *val) {
    if (!list) return 1;
    size_t klen = strlen(key) + 1;
    size_t vlen = strlen(val) + 1;
    if (list->len + (int)(klen + vlen) > list->cap) {
        int next = list->cap ? list->cap * 2 : 512;
        while (next < list->len + (int)(klen + vlen)) next *= 2;
        char *grown = realloc(list->data, (size_t)next);
        if (!grown) return 0;
        list->data = grown;
        list->cap = next;
    }
    memcpy(list->data + list->len, key, klen);
    list->len += (int)klen;
    memcpy(list->data + list->len, val, vlen);
    list->len += (int)vlen;
    list->count += 1;
    return 1;
}

static int listener_is_binary_media(const char *media) {
    if (!media || !*media) return 0;
    static const char *const prefixes[] = {
        "application/octet-stream",
        "multipart/",
        "image/",
        "audio/",
        "video/",
        "application/pdf",
        "application/zip",
        "application/protobuf",
        "application/grpc",
        "application/wasm",
        NULL
    };
    for (int i = 0; prefixes[i]; ++i) {
        const char *p = prefixes[i];
        size_t n = strlen(p);
        size_t j = 0;
        while (j < n && media[j]) {
            char c = media[j];
            if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
            if (c != p[j]) break;
            ++j;
        }
        if (j == n) return 1;
    }
    return 0;
}

static int listener_visible(const char *value, int allow_space) {
    for (const unsigned char *p = (const unsigned char *)value; *p; ++p)
        if (*p < (allow_space ? 32 : 33) || *p > 126) return 0;
    return 1;
}

static int listener_visible_field(const char *value) {
    for (const unsigned char *p = (const unsigned char *)value; *p; ++p)
        if (*p != '\t' && (*p < 32 || *p > 126)) return 0;
    return 1;
}

static const char *listener_headers_ex(char *buffer, int end, ListenerRequest *request,
                                       ListenerHeaderList *capture) {
    const char *invalid = "Invalid HTTP request.";
    if (memchr(buffer, 0, (size_t)end)) return invalid;
    buffer[end - 2] = 0;
    char *line = strstr(buffer, "\r\n");
    if (!line) return invalid;
    *line = 0;
    line += 2;
    char *target = strchr(buffer, ' ');
    if (!target) return invalid;
    *target++ = 0;
    int upload = !strcmp(buffer, "POST") || !strcmp(buffer, "PUT") || !strcmp(buffer, "PATCH");
    if (!upload && strcmp(buffer, "GET") && strcmp(buffer, "DELETE") &&
        strcmp(buffer, "HEAD") && strcmp(buffer, "OPTIONS"))
        return "Expected HTTP GET, POST, PUT, PATCH, DELETE, HEAD or OPTIONS.";
    char *version = strchr(target, ' ');
    if (!version || strcmp(version, " HTTP/1.1")) return invalid;
    *version = 0;
    if (*target != '/' || !listener_visible(target, 0) || strchr(target, '#')) return invalid;
    request->method = buffer;
    request->target = target;

    int host = 0, has_length = 0;
    while (*line) {
        char *next = strstr(line, "\r\n");
        if (!next) return invalid;
        *next = 0;
        char *value = strchr(line, ':');
        if (!value || value == line) return invalid;
        *value++ = 0;
        for (char *p = line; *p; ++p) {
            if (*p >= 'A' && *p <= 'Z') *p += 'a' - 'A';
            else if (!(*p >= 'a' && *p <= 'z') && !(*p >= '0' && *p <= '9') &&
                     !strchr("!#$%&'*+-.^_`|~", *p)) return invalid;
        }
        while (*value == ' ' || *value == '\t') ++value;
        char *tail = next;
        while (tail > value && (tail[-1] == ' ' || tail[-1] == '\t')) --tail;
        *tail = 0;
        if (!listener_visible_field(value)) return invalid;
        if (!listener_header_push(capture, line, value)) return "Cannot allocate HTTP headers.";
        if (!strcmp(line, "connection")) {
            char conn_copy[256];
            size_t vlen = strlen(value);
            if (vlen >= sizeof conn_copy) return invalid;
            memcpy(conn_copy, value, vlen + 1);
            for (char *p = conn_copy; *p; ++p) {
                if (*p == '\t') *p = ' ';
                else if (*p >= 'A' && *p <= 'Z') *p += 'a' - 'A';
            }
            char *p = conn_copy;
            do {
                while (*p == ' ') ++p;
                size_t n = strcspn(p, " ,");
                if (!n || strspn(p, "abcdefghijklmnopqrstuvwxyz0123456789!#$%&'*+-.^_`|~") != n)
                    return invalid;
                if (n == 5 && !memcmp(p, "close", n)) request->close = 1;
                if (n == 7 && !memcmp(p, "upgrade", n)) request->ws_upgrade |= 1;
                p += n;
                while (*p == ' ') ++p;
                if (!*p) break;
                if (*p++ != ',' || !*p) return invalid;
            } while (*p);
        } else if (!strcmp(line, "upgrade")) {
            if (strlen(value) == 9) {
                int match = 1;
                for (int i = 0; i < 9; ++i) {
                    char c = value[i];
                    if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
                    if (c != "websocket"[i]) match = 0;
                }
                if (match) request->ws_upgrade |= 2;
            }
        } else if (!strcmp(line, "host")) {
            if (host || !*value || strpbrk(value, " ,/\\@#")) return invalid;
            host = 1;
        } else if (!strcmp(line, "content-length")) {
            if (has_length || request->chunked || !*value) return invalid;
            has_length = 1;
            for (const char *p = value; *p; ++p) {
                int digit = *p - '0';
                if (digit < 0 || digit > 9) return invalid;
                if (request->length > (INT32_MAX - digit) / 10)
                    return "HTTP request body exceeds maximum supported size.";
                request->length = request->length * 10 + digit;
            }
        } else if (!strcmp(line, "content-type")) {
            if (request->media || !*value || strlen(value) > MEDIA_LIMIT) return invalid;
            request->media = value;
        } else if (!strcmp(line, "authorization")) {
            if (request->authorization) return invalid;
            request->authorization = value;
        } else if (!strcmp(line, "transfer-encoding")) {
            if (has_length || request->chunked) return invalid;
            if (strlen(value) == 7) {
                int is_chunked = 1;
                for (int i = 0; i < 7; ++i) {
                    char c = value[i];
                    if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
                    if (c != "chunked"[i]) is_chunked = 0;
                }
                if (is_chunked) {
                    request->chunked = 1;
                    line = next + 2;
                    continue;
                }
            }
            return "Unsupported HTTP transfer encoding.";
        } else if (!strcmp(line, "expect")) {
            for (char *p = value; *p; ++p)
                if (*p >= 'A' && *p <= 'Z') *p += 'a' - 'A';
            if (!upload || request->expect_continue || strcmp(value, "100-continue"))
                return "Unsupported HTTP expectation.";
            request->expect_continue = 1;
        }
        line = next + 2;
    }
    if (!host) return "HTTP Host header required.";
    if (upload && !has_length && !request->chunked) return "HTTP POST and PUT require Content-Length.";
    if (!request->media) request->media = "";
    return NULL;
}

static inline const char *listener_headers(char *buffer, int end, ListenerRequest *request) {
    return listener_headers_ex(buffer, end, request, NULL);
}

static Text *listener_text(const char *s) {
    return csxx_string(s, (int64_t)strlen(s));
}

// Return -1 for a bad server configuration, 0 for a rejected request,
// and 1 for a match. Never format or retain either argument.
int32_t csxx_listener_bearer(const Text *header, const Text *expected) {
    if (!valid_bearer_token(expected)) return -1;
    if (!header || header->bytes < 7 || header->data[6] != ' ') return 0;
    for (int i = 0; i < 6; i++)
        if ((header->data[i] | 32) != "bearer"[i]) return 0;
    int start = 7;
    while (start < header->bytes && header->data[start] == ' ') ++start;
    if (header->bytes - start != expected->bytes) return 0;
    // Compare all equal-length credential bytes even after a mismatch.
    volatile unsigned int difference = 0;
    for (int i = 0; i < expected->bytes; ++i)
        difference |= (unsigned char)expected->data[i] ^ (unsigned char)header->data[start + i];
    return difference == 0;
}

static const char *listener_request_ex(ListenerSocket fd, Text **parts, int64_t deadline,
                                       ListenerSockets *sockets, uint8_t **raw_out,
                                       int32_t *raw_len_out, ListenerHeaderList *hdr_out) {
    char buffer[HEADER_LIMIT];
    int used = 0, end = 3;
    for (;;) {
        if (used == HEADER_LIMIT) return "HTTP headers exceed 16 KiB.";
        const char *error = listener_read(fd, buffer + used, HEADER_LIMIT - used, &used, deadline);
        if (error) return error;
        while (end < used && memcmp(buffer + end - 3, "\r\n\r\n", 4)) ++end;
        if (end < used) break;
    }
    ++end;
    ListenerRequest request = {0};
    const char *error = listener_headers_ex(buffer, end, &request, hdr_out);
    if (error) return error;
    char *body = NULL;
    long long charged_bytes = 0;
    ChunkDecoder chunk = {0};
    int received = used - end;
    if (request.chunked) {
        if (!received && request.expect_continue) {
            static const char interim[] = "HTTP/1.1 100 Continue\r\n\r\n";
            error = listener_write(fd, interim, sizeof interim - 1, deadline);
            if (error) goto finish;
        }
        if (received > 0) {
            error = listener_chunk_feed(&chunk, sockets, buffer + end, received, NULL);
            if (error) goto finish;
        }
        char scratch[16384];
        while (chunk.state != CHUNK_DONE) {
            int got = 0;
            error = listener_read(fd, scratch, (int)sizeof scratch, &got, deadline);
            if (error) goto finish;
            error = listener_chunk_feed(&chunk, sockets, scratch, got, NULL);
            if (error) goto finish;
        }
        body = (char *)chunk.out;
        chunk.out = NULL;
        request.length = chunk.out_len;
        charged_bytes = chunk.charged;
        chunk.charged = 0;
    } else {
        if (request.length > sockets->max_body)
            return listener_body_limit_error(sockets->max_body, 0);
        if (received > request.length) return "Unexpected bytes after HTTP request.";
        if (!listener_charge(sockets, request.length)) return listener_budget_error;
        charged_bytes = request.length;
        if (received < request.length) {
            if (!received && request.expect_continue) {
                static const char interim[] = "HTTP/1.1 100 Continue\r\n\r\n";
                error = listener_write(fd, interim, sizeof interim - 1, deadline);
                if (error) goto finish;
            }
            body = malloc((size_t)request.length);
            if (!body) {
                error = "Cannot allocate HTTP request body.";
                goto finish;
            }
            memcpy(body, buffer + end, (size_t)received);
            while (received < request.length) {
                error = listener_read(fd, body + received, request.length - received, &received, deadline);
                if (error) goto finish;
            }
        }
    }
    const char *raw_src = body ? body : buffer + end;
    parts[2] = decode_utf8(raw_src, request.length, 0);
    if (!parts[2] && (sockets->allow_binary || listener_is_binary_media(request.media))) {
        parts[2] = listener_text("");
    }
    if (parts[2] && raw_out && raw_len_out && request.length > 0) {
        uint8_t *copy = malloc((size_t)request.length);
        if (!copy) {
            error = "Cannot allocate HTTP request body.";
            goto finish;
        }
        memcpy(copy, raw_src, (size_t)request.length);
        *raw_out = copy;
        *raw_len_out = request.length;
    }
finish:
    listener_chunk_reset(&chunk, sockets);
    free(body);
    listener_refund(sockets, charged_bytes);
    if (error) return error;
    if (!parts[2]) return "Invalid UTF-8 HTTP request body.";
    parts[0] = listener_text(request.method);
    parts[1] = listener_text(request.target);
    parts[3] = listener_text(request.media);
    if (request.authorization) parts[6] = listener_text(request.authorization);
    return NULL;
}

static inline const char *listener_request(ListenerSocket fd, Text **parts, int64_t deadline,
                                           ListenerSockets *sockets) {
    return listener_request_ex(fd, parts, deadline, sockets, NULL, NULL, NULL);
}

static const char *listener_accept(Listener *listener, int32_t timeout, Text **parts,
                                   Listener **connection) {
    if (!listener) return "HTTP listener is stopped.";
    if (timeout <= 0) return "Expected a positive HTTP listener timeout.";
    ListenerSockets *sockets = listener->sockets;
    listener_lock();
    int slot = listener_slot(sockets);
    int pending_reads = sockets->readers;
    listener_unlock();
    if (sockets->sessions) return "HTTPS requires the listener reactor.";
    if (pending_reads) return "An asynchronous HTTP accept is pending.";
    if (slot < 0) return "Close a pending HTTP response before accepting another.";
    int64_t deadline = listener_now() + timeout;
    for (;;) {
        const char *error = listener_wait(sockets->server, 0, deadline);
        if (error) return error;
        struct sockaddr_storage address = {0};
        ListenerLength length = sizeof address;
        ListenerSocket fd = accept(sockets->server, (struct sockaddr *)&address, &length);
        if (fd == NO_SOCKET) {
            if (listener_retry()) continue;
            return "Could not accept HTTP connection.";
        }
        if (!listener_peer_allowed_any(sockets, &address) ||
            !listener_configure(fd)) {
            CLOSE_SOCKET(fd);
            return "Expected a loopback HTTP connection.";
        }
        uint8_t *raw_body = NULL;
        int32_t raw_len = 0;
        ListenerHeaderList hdrs = {0};
        error = listener_request_ex(fd, parts, deadline, sockets, &raw_body, &raw_len, &hdrs);
        if (error) {
            free(raw_body);
            free(hdrs.data);
            CLOSE_SOCKET(fd);
            return error;
        }
        Listener *client = listener_attach(listener, slot, fd, timeout);
        client->raw_body = raw_body;
        client->raw_body_len = raw_len;
        client->raw_headers = hdrs.data;
        client->raw_headers_count = hdrs.count;
        *connection = client;
        return NULL;
    }
}

void *csxx_listener_accept(void *handle, int32_t timeout_ms, void *data) {
    Array *result = data;
    if (!result || result->object.kind != GC_ARRAY || result->length != 7 ||
        result->stride != sizeof(Text *)) FAIL("invalid listener result buffer");
    Text **parts = (Text **)result->data;
    Listener *connection = NULL;
    const char *error = listener_accept(live_listener(handle), timeout_ms, parts, &connection);
    if (error) parts[4] = listener_text(error);
    return connection;
}

static const char *listener_reason(int status) {
    switch (status) {
        case 200: return "OK";
        case 201: return "Created";
        case 202: return "Accepted";
        case 204: return "No Content";
        case 304: return "Not Modified";
        case 400: return "Bad Request";
        case 401: return "Unauthorized";
        case 403: return "Forbidden";
        case 404: return "Not Found";
        case 405: return "Method Not Allowed";
        case 409: return "Conflict";
        case 413: return "Content Too Large";
        case 429: return "Too Many Requests";
        case 500: return "Internal Server Error";
        case 503: return "Service Unavailable";
        default: return "Response";
    }
}

static const char *response_headers(int32_t status, Text *media, Text *body, int allow,
                                    int32_t max_response_body, char *headers,
                                    size_t size, int *length_out) {
    if (status < 200 || status > 599) return "Invalid HTTP response status.";
    if (!media || !media->bytes || media->bytes > MEDIA_LIMIT || !c_string(media) ||
        !listener_visible(media->data, 1) || media->data[0] == ' ')
        return "Invalid HTTP response content type.";
    int bytes = body ? body->bytes : 0;
    if (bytes > max_response_body) return listener_body_limit_error(max_response_body, 1);
    if (bytes && (status == 204 || status == 205 || status == 304))
        return "This HTTP status does not allow a response body.";
    char length[48] = {0};
    if (status != 204 && status != 304)
        snprintf(length, sizeof length, "Content-Length: %d\r\n", bytes);
    char methods[64] = {0};
    if (allow & 15) {
        static const char *const names[] = {"GET", "POST", "PUT", "DELETE"};
        strcpy(methods, "Allow: ");
        for (int i = 0; i < 4; ++i) {
            if (!(allow & (1 << i))) continue;
            if (allow & ((1 << i) - 1)) strcat(methods, ", ");
            strcat(methods, names[i]);
        }
        strcat(methods, "\r\n");
    }
    int n = snprintf(headers, size,
                     "HTTP/1.1 %d %s\r\nContent-Type: %s\r\n%s%s%sConnection: %s\r\n\r\n",
                     status, listener_reason(status), media->data, length, methods,
                     allow & BEARER_CHALLENGE ? "WWW-Authenticate: Bearer\r\n" : "",
                     allow & REUSE_RESPONSE ? "keep-alive" : "close");
    if (n < 0 || (size_t)n >= size) return "Cannot format HTTP response.";
    *length_out = n;
    return NULL;
}

static const char *listener_reply(Listener *client, int32_t status, Text *media, Text *body, int allow) {
    char headers[MEDIA_LIMIT + 256];
    int n = 0, bytes = body ? body->bytes : 0;
    const char *error = response_headers(status, media, body, allow,
                                         client->sockets->max_response_body,
                                         headers, sizeof headers, &n);
    if (error) return error;
    listener_lock();
    ListenerSocket fd = client->sockets->sessions ? NO_SOCKET : client->sockets->clients[client->slot];
    listener_unlock();
    if (fd == NO_SOCKET) return "HTTP request is no longer active.";
    int64_t deadline = listener_now() + client->timeout;
    int *sent = NULL;
#ifdef CSXX_TASKS
    if (client->trace) {
        client->trace->writing = profile_now();
        sent = &client->trace->sent;
    }
#endif
    error = listener_write_counted(fd, headers, n, deadline, sent);
    if (!error && bytes) error = listener_write_counted(fd, body->data, bytes, deadline, sent);
    return error;
}

void *csxx_listener_reply(void *handle, void *connection, int32_t status, void *media, void *body,
                          int32_t allow) {
    Listener *listener = live_listener(handle);
    Listener *client = connection;
    // Closed handles lose their table pointer before a slot can be reused.
    if (!listener || !client || client->object.kind != GC_LISTENER ||
        client->sockets != listener->sockets || client->slot == LISTENER_SERVER)
        return listener_text("HTTP request is no longer active.");
    int bytes = body ? ((Text *)body)->bytes : 0;
#ifdef CSXX_TASKS
    ListenerTrace *trace = client->trace;
    if (trace) {
        trace->reply = profile_now();
        trace->status = status;
    }
#endif
    const char *error = listener_budget_error;
    if (listener_charge(client->sockets, bytes)) {
        error = listener_reply(client, status, media, body, allow);
        listener_refund(client->sockets, bytes);
    }
#ifdef CSXX_TASKS
    if (trace) {
        trace->outcome = !error ? "ok" : error == listener_budget_error ? "budget" :
            error == listener_timeout_error ? "timeout" : "write_error";
        trace->peak = atomic_load_explicit(&client->sockets->peak_buffered, memory_order_relaxed);
        trace->finished = profile_now();
        client->trace = NULL;
    }
#endif
    csxx_listener_stop(client);
#ifdef CSXX_TASKS
    if (trace) listener_trace_finish(trace);
#endif
    return error ? listener_text(error) : NULL;
}

void *csxx_listener_take_raw_body(void *conn) {
    Listener *client = conn;
    if (!client || client->object.kind != GC_LISTENER || !client->raw_body || client->raw_body_len <= 0) {
        return csxx_array(0, 1, NULL);
    }
    int32_t len = client->raw_body_len;
    Array *arr = csxx_array(len, 1, NULL);
    if (arr) memcpy(arr->data, client->raw_body, (size_t)len);
    free(client->raw_body);
    client->raw_body = NULL;
    client->raw_body_len = 0;
    return arr;
}

void *csxx_listener_take_headers(void *conn) {
    Listener *client = conn;
    if (!client || client->object.kind != GC_LISTENER || !client->raw_headers || client->raw_headers_count <= 0) {
        return text_array(0);
    }
    int32_t total = client->raw_headers_count * 2;
    Array *arr = text_array(total);
    Text **out = (Text **)arr->data;
    const char *p = client->raw_headers;
    for (int32_t i = 0; i < total; ++i) {
        size_t n = strlen(p);
        out[i] = csxx_string(p, (int64_t)n);
        p += n + 1;
    }
    free(client->raw_headers);
    client->raw_headers = NULL;
    client->raw_headers_count = 0;
    return arr;
}

static const char *response_headers_v2(int32_t status, Text *media, int32_t body_bytes,
                                       Text *extra, int allow, int32_t max_response_body,
                                       char *headers, size_t size, int *length_out) {
    if (status < 200 || status > 599) return "Invalid HTTP response status.";
    if (!media || !media->bytes || media->bytes > MEDIA_LIMIT || !c_string(media) ||
        !listener_visible(media->data, 1) || media->data[0] == ' ')
        return "Invalid HTTP response content type.";
    if (body_bytes < 0 || body_bytes > max_response_body)
        return listener_body_limit_error(max_response_body, 1);
    if (body_bytes && (status == 204 || status == 205 || status == 304))
        return "This HTTP status does not allow a response body.";
    const char *extra_str = (extra && extra->bytes > 0) ? extra->data : "";
    if (extra && extra->bytes > 8192) return "HTTP response headers exceed limit.";
    char length[48] = {0};
    if (status != 204 && status != 304)
        snprintf(length, sizeof length, "Content-Length: %d\r\n", (int)body_bytes);
    char methods[64] = {0};
    if (allow & 15) {
        static const char *const names[] = {"GET", "POST", "PUT", "DELETE"};
        strcpy(methods, "Allow: ");
        for (int i = 0; i < 4; ++i) {
            if (!(allow & (1 << i))) continue;
            if (allow & ((1 << i) - 1)) strcat(methods, ", ");
            strcat(methods, names[i]);
        }
        strcat(methods, "\r\n");
    }
    int n = snprintf(headers, size,
                     "HTTP/1.1 %d %s\r\nContent-Type: %s\r\n%s%s%s%sConnection: %s\r\n\r\n",
                     status, listener_reason(status), media->data, length, methods,
                     allow & BEARER_CHALLENGE ? "WWW-Authenticate: Bearer\r\n" : "",
                     extra_str,
                     allow & REUSE_RESPONSE ? "keep-alive" : "close");
    if (n < 0 || (size_t)n >= size) return "Cannot format HTTP response.";
    *length_out = n;
    return NULL;
}

void *csxx_listener_reply_v2(void *handle, void *connection, int32_t status, void *media,
                             void *body_arr, void *extra_hdrs, int32_t allow) {
    Listener *listener = live_listener(handle);
    Listener *client = connection;
    if (!listener || !client || client->object.kind != GC_LISTENER ||
        client->sockets != listener->sockets || client->slot == LISTENER_SERVER)
        return listener_text("HTTP request is no longer active.");
    Array *arr = body_arr ? array_storage(body_arr) : NULL;
    int32_t bytes = arr ? arr->length : 0;
    char headers[HEADER_LIMIT];
    int n = 0;
    const char *error = response_headers_v2(status, media, bytes, extra_hdrs, allow,
                                            client->sockets->max_response_body,
                                            headers, sizeof headers, &n);
    if (!error) {
        if (!listener_charge(client->sockets, bytes)) {
            error = listener_budget_error;
        } else {
            listener_lock();
            ListenerSocket fd = client->sockets->sessions ? NO_SOCKET : client->sockets->clients[client->slot];
            listener_unlock();
            if (fd == NO_SOCKET) {
                error = "HTTP request is no longer active.";
            } else {
                int64_t deadline = listener_now() + client->timeout;
                error = listener_write_counted(fd, headers, n, deadline, NULL);
                if (!error && bytes)
                    error = listener_write_counted(fd, (const char *)arr->data, bytes, deadline, NULL);
            }
            listener_refund(client->sockets, bytes);
        }
    }
    csxx_listener_stop(client);
    return error ? listener_text(error) : NULL;
}

void *csxx_listener_stream_chunk(void *handle, void *connection, void *wire_arr, int32_t close_after) {
    Listener *listener = live_listener(handle);
    Listener *client = connection;
    if (!listener || !client || client->object.kind != GC_LISTENER ||
        client->sockets != listener->sockets || client->slot == LISTENER_SERVER)
        return listener_text("HTTP stream is no longer active.");
    Array *arr = wire_arr ? array_storage(wire_arr) : NULL;
    int32_t bytes = arr ? arr->length : 0;
    listener_lock();
    ListenerSocket fd = client->sockets->sessions ? NO_SOCKET : client->sockets->clients[client->slot];
    listener_unlock();
    if (fd == NO_SOCKET) return listener_text("HTTP stream requires async I/O on TLS or is closed.");
    if (!client->streaming) {
        listener_set_nodelay(fd);
        client->streaming = 1;
    }
    const char *error = NULL;
    if (bytes > 0) {
        int64_t deadline = listener_now() + client->timeout;
        error = listener_write_counted(fd, (const char *)arr->data, bytes, deadline, NULL);
    }
    if (error || close_after) csxx_listener_stop(client);
    return error ? listener_text(error) : NULL;
}

void csxx_listener_close_conn(void *handle, void *connection) {
    (void)handle;
    Listener *client = connection;
    if (client && client->object.kind == GC_LISTENER && client->slot != LISTENER_SERVER) {
        csxx_listener_stop(client);
    }
}

int32_t csxx_listener_is_open(void *handle, void *connection) {
    Listener *owner = live_listener(handle);
    Listener *client = connection;
    if (!owner || !client || client->object.kind != GC_LISTENER ||
        client->sockets != owner->sockets || client->slot == LISTENER_SERVER)
        return 0;
    listener_lock();
    int open = client->sockets->reserved[client->slot] ||
               client->sockets->clients[client->slot] != NO_SOCKET;
    listener_unlock();
    return open;
}

// Self-contained RFC 3174 SHA-1 + RFC 4648 Base64 for RFC 6455 Sec-WebSocket-Accept.
static void ws_sha1(const uint8_t *msg, size_t len, uint8_t out[20]) {
    uint32_t h0 = 0x67452301u, h1 = 0xEFCDAB89u, h2 = 0x98BADCFEu, h3 = 0x10325476u, h4 = 0xC3D2E1F0u;
    size_t padded = ((len + 9 + 63) / 64) * 64;
    uint8_t *buf = calloc(1, padded);
    if (!buf) FAIL("out of memory");
    if (len) memcpy(buf, msg, len);
    buf[len] = 0x80;
    uint64_t bit_len = (uint64_t)len * 8u;
    for (int i = 0; i < 8; ++i) buf[padded - 1 - i] = (uint8_t)(bit_len >> (i * 8));
    for (size_t off = 0; off < padded; off += 64) {
        uint32_t w[80];
        for (int i = 0; i < 16; ++i) {
            w[i] = ((uint32_t)buf[off + i * 4] << 24) |
                   ((uint32_t)buf[off + i * 4 + 1] << 16) |
                   ((uint32_t)buf[off + i * 4 + 2] << 8) |
                   ((uint32_t)buf[off + i * 4 + 3]);
        }
        for (int i = 16; i < 80; ++i) {
            uint32_t x = w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16];
            w[i] = (x << 1) | (x >> 31);
        }
        uint32_t a = h0, b = h1, c = h2, d = h3, e = h4;
        for (int i = 0; i < 80; ++i) {
            uint32_t f, k;
            if (i < 20) { f = (b & c) | ((~b) & d); k = 0x5A827999u; }
            else if (i < 40) { f = b ^ c ^ d; k = 0x6ED9EBA1u; }
            else if (i < 60) { f = (b & c) | (b & d) | (c & d); k = 0x8F1BBCDCu; }
            else { f = b ^ c ^ d; k = 0xCA62C1D6u; }
            uint32_t tmp = ((a << 5) | (a >> 27)) + f + e + k + w[i];
            e = d; d = c; c = (b << 30) | (b >> 2); b = a; a = tmp;
        }
        h0 += a; h1 += b; h2 += c; h3 += d; h4 += e;
    }
    free(buf);
    uint32_t hs[5] = {h0, h1, h2, h3, h4};
    for (int i = 0; i < 5; ++i) {
        out[i * 4] = (uint8_t)(hs[i] >> 24);
        out[i * 4 + 1] = (uint8_t)(hs[i] >> 16);
        out[i * 4 + 2] = (uint8_t)(hs[i] >> 8);
        out[i * 4 + 3] = (uint8_t)hs[i];
    }
}

void *csxx_listener_ws_key(void *key_obj) {
    Text *key = key_obj;
    if (!key || !key->bytes || key->bytes > 128) return listener_text("");
    static const char guid[] = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    uint8_t concat[128 + 36];
    memcpy(concat, key->data, (size_t)key->bytes);
    memcpy(concat + key->bytes, guid, 36);
    uint8_t digest[20];
    ws_sha1(concat, (size_t)key->bytes + 36, digest);
    static const char b64[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    char out[29];
    int o = 0;
    for (int i = 0; i < 18; i += 3) {
        uint32_t v = ((uint32_t)digest[i] << 16) | ((uint32_t)digest[i + 1] << 8) | digest[i + 2];
        out[o++] = b64[(v >> 18) & 63];
        out[o++] = b64[(v >> 12) & 63];
        out[o++] = b64[(v >> 6) & 63];
        out[o++] = b64[v & 63];
    }
    uint32_t rem = ((uint32_t)digest[18] << 16) | ((uint32_t)digest[19] << 8);
    out[o++] = b64[(rem >> 18) & 63];
    out[o++] = b64[(rem >> 12) & 63];
    out[o++] = b64[(rem >> 6) & 63];
    out[o++] = '=';
    out[o] = '\0';
    return csxx_string(out, 28);
}

// Synchronous WebSocket message reader (for non-async callers).
void *csxx_listener_ws_recv(void *handle, void *connection) {
    Listener *listener = live_listener(handle);
    Listener *client = connection;
    if (!listener || !client || client->object.kind != GC_LISTENER ||
        client->sockets != listener->sockets || client->slot == LISTENER_SERVER)
        return NULL;
    listener_lock();
    ListenerSocket fd = client->sockets->sessions ? NO_SOCKET : client->sockets->clients[client->slot];
    listener_unlock();
    if (fd == NO_SOCKET) return NULL;
    int64_t deadline = listener_now() + client->timeout;
    uint8_t *msg = NULL;
    int32_t msg_len = 0;
    uint8_t msg_opcode = 0;
    for (;;) {
        uint8_t hdr[2];
        int got = 0;
        while (got < 2) {
            if (listener_read(fd, (char *)hdr + got, 2 - got, &got, deadline)) {
                free(msg);
                csxx_listener_stop(client);
                return NULL;
            }
        }
        int fin = (hdr[0] & 0x80) != 0;
        uint8_t opcode = hdr[0] & 0x0F;
        int masked = (hdr[1] & 0x80) != 0;
        uint64_t plen = hdr[1] & 0x7F;
        if (plen == 126) {
            uint8_t ext[2];
            got = 0;
            while (got < 2) {
                if (listener_read(fd, (char *)ext + got, 2 - got, &got, deadline)) {
                    free(msg);
                    csxx_listener_stop(client);
                    return NULL;
                }
            }
            plen = ((uint64_t)ext[0] << 8) | ext[1];
        } else if (plen == 127) {
            uint8_t ext[8];
            got = 0;
            while (got < 8) {
                if (listener_read(fd, (char *)ext + got, 8 - got, &got, deadline)) {
                    free(msg);
                    csxx_listener_stop(client);
                    return NULL;
                }
            }
            plen = 0;
            for (int i = 0; i < 8; ++i) plen = (plen << 8) | ext[i];
        }
        if (plen > (uint64_t)client->sockets->max_body) {
            free(msg);
            csxx_listener_stop(client);
            return NULL;
        }
        uint8_t mask[4] = {0};
        if (masked) {
            got = 0;
            while (got < 4) {
                if (listener_read(fd, (char *)mask + got, 4 - got, &got, deadline)) {
                    free(msg);
                    csxx_listener_stop(client);
                    return NULL;
                }
            }
        }
        uint8_t *frame = plen ? malloc((size_t)plen) : NULL;
        if (plen && !frame) FAIL("out of memory");
        got = 0;
        while (got < (int)plen) {
            if (listener_read(fd, (char *)frame + got, (int)plen - got, &got, deadline)) {
                free(frame);
                free(msg);
                csxx_listener_stop(client);
                return NULL;
            }
        }
        if (masked) {
            for (size_t i = 0; i < (size_t)plen; ++i) frame[i] ^= mask[i & 3];
        }
        if (opcode == 9) {
            // Ping -> reply Pong (0x8A) immediately and continue waiting for data frame.
            if (plen <= 125) {
                uint8_t pong[127];
                pong[0] = 0x8A;
                pong[1] = (uint8_t)plen;
                if (plen) memcpy(pong + 2, frame, (size_t)plen);
                (void)listener_write(fd, (const char *)pong, 2 + (int)plen, deadline);
            }
            free(frame);
            continue;
        }
        if (opcode == 10) {
            free(frame);
            continue;
        }
        if (opcode == 8) {
            free(msg);
            Array *out = csxx_array(1 + (int32_t)plen, 1, NULL);
            if (out) {
                out->data[0] = 8;
                if (plen) memcpy(out->data + 1, frame, (size_t)plen);
            }
            free(frame);
            csxx_listener_stop(client);
            return out;
        }
        if (opcode == 1 || opcode == 2) {
            msg_opcode = opcode;
        } else if (opcode != 0 || !msg_opcode) {
            free(frame);
            free(msg);
            csxx_listener_stop(client);
            return NULL;
        }
        if (msg_len + (int64_t)plen > client->sockets->max_body) {
            free(frame);
            free(msg);
            csxx_listener_stop(client);
            return NULL;
        }
        if (plen) {
            uint8_t *grown = realloc(msg, (size_t)msg_len + (size_t)plen);
            if (!grown) FAIL("out of memory");
            memcpy(grown + msg_len, frame, (size_t)plen);
            msg = grown;
            msg_len += (int32_t)plen;
        }
        free(frame);
        if (fin) {
            Array *out = csxx_array(1 + msg_len, 1, NULL);
            if (out) {
                out->data[0] = msg_opcode;
                if (msg_len) memcpy(out->data + 1, msg, (size_t)msg_len);
            }
            free(msg);
            return out;
        }
    }
}
