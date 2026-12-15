// Optional System.Net loopback server. Each accepted client gets a separate
// handle and keeps its own write timeout. No process-wide socket table is needed.
#ifdef _WIN32
typedef SOCKET ListenerSocket;
typedef int ListenerLength;
#define NO_SOCKET INVALID_SOCKET
#define CLOSE_SOCKET closesocket
#else
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
typedef int ListenerSocket;
typedef socklen_t ListenerLength;
#define NO_SOCKET (-1)
#define CLOSE_SOCKET close
#endif

enum { LISTENER_CAPACITY = 1024, LISTENER_SERVER = -1, REUSE_RESPONSE = 16 };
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
    int references, stopped, readers;
    int capacity, cursor, idle_ms, max_requests, max_body;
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

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    ListenerSockets *sockets;
    int32_t slot, port, timeout, requests;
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

static Listener *listener_new(ListenerSocket server, int32_t port, uint64_t tag,
                              int capacity, int idle_ms, int max_requests, int max_body) {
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
    int flags = fcntl(fd, F_GETFL);
    return flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 &&
           fcntl(fd, F_SETFD, FD_CLOEXEC) == 0;
#endif
}

void *csxx_listen(int32_t port, int32_t capacity, int32_t idle_ms, int32_t max_requests,
                  int32_t max_body, int64_t handle_class_tag) {
    if (port < 0 || port > 65535 || capacity < 1 || capacity > LISTENER_CAPACITY ||
        idle_ms < 0 || max_requests < 1 || max_body < 0 || max_body > PAYLOAD_LIMIT) return NULL;
#ifdef _WIN32
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data)) return NULL;
#endif
    ListenerSocket fd = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    struct sockaddr_in address = {0};
    address.sin_family = AF_INET;
    address.sin_port = htons((uint16_t)port);
    address.sin_addr.s_addr = htonl(listener_address);
    ListenerLength length = sizeof address;
    if (fd == NO_SOCKET || !listener_configure(fd)) goto fail;
#ifdef _WIN32
    int exclusive = 1;
    if (setsockopt(fd, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (const char *)&exclusive,
                   sizeof exclusive)) goto fail;
#endif
    if (bind(fd, (struct sockaddr *)&address, sizeof address) || listen(fd, capacity < 16 ? 16 : capacity) ||
        getsockname(fd, (struct sockaddr *)&address, &length)) goto fail;
    return listener_new(fd, ntohs(address.sin_port), (uint64_t)handle_class_tag,
                        capacity, idle_ms, max_requests, max_body);

fail:
    if (fd != NO_SOCKET) CLOSE_SOCKET(fd);
#ifdef _WIN32
    WSACleanup();
#endif
    return NULL;
}

int32_t csxx_listener_port(void *handle) {
    Listener *listener = live_listener(handle);
    return listener ? listener->port : 0;
}

static void listener_close_client(ListenerSockets *sockets, int slot) {
    ListenerSocket fd = sockets->clients[slot];
    if (fd != NO_SOCKET) CLOSE_SOCKET(fd);
    sockets->clients[slot] = NO_SOCKET;
}

// Called under the scheduler lock. An in-progress accept still polls the
// listening descriptor. The last such operation closes it after Stop.
static void listener_stop_sockets(ListenerSockets *sockets) {
    sockets->stopped = 1;
    if (!sockets->readers && sockets->server != NO_SOCKET) {
        CLOSE_SOCKET(sockets->server);
        sockets->server = NO_SOCKET;
    }
    for (int i = 0; i < sockets->capacity; ++i) listener_close_client(sockets, i);
}

static void listener_unref(ListenerSockets *sockets) {
    --sockets->references;
#ifdef CSXX_TASKS
    // Idle entries cannot outlive the last real handle indefinitely.
    if (sockets->parked && sockets->references == sockets->parked) listener_wake();
#endif
    if (!sockets->references) {
        listener_stop_sockets(sockets);
#ifdef _WIN32
        WSACleanup();
#endif
        free(sockets);
    }
}

static void listener_drop(void *handle, int stop) {
    Listener *listener = handle;
    if (!listener || listener->object.kind != GC_LISTENER || !listener->sockets) return;
    ListenerSockets *sockets = listener->sockets;
    listener->sockets = NULL;
    listener_lock();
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
}

static void listener_release(void *handle) {
    listener_drop(handle, 0);
}

void csxx_listener_stop(void *handle) {
    listener_drop(handle, 1);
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
    return (int64_t)GetTickCount64();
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
        if (remaining <= 0) return "HTTP listener timed out.";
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

static const char *listener_write(ListenerSocket fd, const char *src, int size, int64_t deadline) {
    while (size > 0) {
        const char *error = listener_wait(fd, 1, deadline);
        if (error) return error;
#ifdef _WIN32
        int count = send(fd, src, size, 0);
#else
        int count = (int)send(fd, src, (size_t)size, MSG_NOSIGNAL);
#endif
        if (count > 0) {
            src += count;
            size -= count;
        } else if (!count || !listener_retry()) {
            return "Could not write HTTP response.";
        }
    }
    return NULL;
}

// Headers are parsed in place. The body is a separate length-delimited byte
// range so an embedded NUL there is valid and survives UTF-8 conversion.
typedef struct {
    const char *method, *target, *media;
    int length, expect_continue, close;
} ListenerRequest;

static int listener_visible(const char *value, int allow_space) {
    for (const unsigned char *p = (const unsigned char *)value; *p; ++p)
        if (*p < (allow_space ? 32 : 33) || *p > 126) return 0;
    return 1;
}

static const char *listener_headers(char *buffer, int end, ListenerRequest *request) {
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
    int upload = !strcmp(buffer, "POST") || !strcmp(buffer, "PUT");
    if (!upload && strcmp(buffer, "GET") && strcmp(buffer, "DELETE"))
        return "Expected HTTP GET, POST, PUT or DELETE.";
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
        if (!strcmp(line, "connection")) {
            // A close token on any line wins, including in a mixed-case list.
            for (char *p = value; *p; ++p) {
                if (*p == '\t') *p = ' ';
                else if (*p >= 'A' && *p <= 'Z') *p += 'a' - 'A';
            }
            char *p = value;
            do {
                while (*p == ' ') ++p;
                size_t n = strcspn(p, " ,");
                if (!n || strspn(p, "abcdefghijklmnopqrstuvwxyz0123456789!#$%&'*+-.^_`|~") != n)
                    return invalid;
                if (n == 5 && !memcmp(p, "close", n)) request->close = 1;
                p += n;
                while (*p == ' ') ++p;
                if (!*p) break;
                if (*p++ != ',' || !*p) return invalid;
            } while (*p);
        }
        if (!listener_visible(value, 1)) return invalid;
        if (!strcmp(line, "host")) {
            if (host || !*value || strpbrk(value, " ,/\\@#")) return invalid;
            host = 1;
        } else if (!strcmp(line, "content-length")) {
            if (has_length || !*value) return invalid;
            has_length = 1;
            for (const char *p = value; *p; ++p) {
                int digit = *p - '0';
                if (digit < 0 || digit > 9) return invalid;
                if (request->length > (PAYLOAD_LIMIT - digit) / 10)
                    return "HTTP request body exceeds 8 MiB.";
                request->length = request->length * 10 + digit;
            }
        } else if (!strcmp(line, "content-type")) {
            if (request->media || !*value || strlen(value) > MEDIA_LIMIT) return invalid;
            request->media = value;
        } else if (!strcmp(line, "transfer-encoding")) {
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
    if (upload && !has_length) return "HTTP POST and PUT require Content-Length.";
    if (!request->media) request->media = "";
    return NULL;
}

static Text *listener_text(const char *s) {
    return csxx_string(s, (int64_t)strlen(s));
}

static const char *listener_request(ListenerSocket fd, Text **parts, int64_t deadline, int max_body) {
    char buffer[HEADER_LIMIT];
    int used = 0, end = 3;
    // Continue at the last possible delimiter across partial reads.
    for (;;) {
        if (used == HEADER_LIMIT) return "HTTP headers exceed 16 KiB.";
        const char *error = listener_read(fd, buffer + used, HEADER_LIMIT - used, &used, deadline);
        if (error) return error;
        while (end < used && memcmp(buffer + end - 3, "\r\n\r\n", 4)) ++end;
        if (end < used) break;
    }
    ++end;
    ListenerRequest request = {0};
    const char *error = listener_headers(buffer, end, &request);
    if (error) return error;
    if (request.length > max_body) return "HTTP body exceeds MaxRequestBodyBytes.";
    int received = used - end;
    if (received > request.length) return "Unexpected bytes after HTTP request.";
    char *body = NULL;
    if (received < request.length) {
        // A client sending a large POST can wait for acknowledgement before
        // transmitting its payload. Validate the framing and size first.
        if (!received && request.expect_continue) {
            static const char interim[] = "HTTP/1.1 100 Continue\r\n\r\n";
            error = listener_write(fd, interim, sizeof interim - 1, deadline);
            if (error) return error;
        }
        body = malloc((size_t)request.length);
        if (!body) return "Cannot allocate HTTP request body.";
        memcpy(body, buffer + end, (size_t)received);
        while (received < request.length) {
            error = listener_read(fd, body + received, request.length - received, &received, deadline);
            if (error) {
                free(body);
                return error;
            }
        }
    }
    parts[2] = decode_utf8(body ? body : buffer + end, request.length, 0);
    free(body);
    if (!parts[2]) return "Invalid UTF-8 HTTP request body.";
    parts[0] = listener_text(request.method);
    parts[1] = listener_text(request.target);
    parts[3] = listener_text(request.media);
    return NULL;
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
    if (pending_reads) return "An asynchronous HTTP accept is pending.";
    if (slot < 0) return "Close a pending HTTP response before accepting another.";
    int64_t deadline = listener_now() + timeout;
    for (;;) {
        const char *error = listener_wait(sockets->server, 0, deadline);
        if (error) return error;
        struct sockaddr_in address = {0};
        ListenerLength length = sizeof address;
        ListenerSocket fd = accept(sockets->server, (struct sockaddr *)&address, &length);
        if (fd == NO_SOCKET) {
            if (listener_retry()) continue;
            return "Could not accept HTTP connection.";
        }
        if (address.sin_family != AF_INET || address.sin_addr.s_addr != htonl(listener_address) ||
            !listener_configure(fd)) {
            CLOSE_SOCKET(fd);
            return "Expected a loopback HTTP connection.";
        }
        error = listener_request(fd, parts, deadline, sockets->max_body);
        if (error) {
            CLOSE_SOCKET(fd);
            return error;
        }
        *connection = listener_attach(listener, slot, fd, timeout);
        return NULL;
    }
}

void *csxx_listener_accept(void *handle, int32_t timeout_ms, void *data) {
    Array *result = data;
    if (!result || result->object.kind != GC_ARRAY || result->length != 5 ||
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
        case 404: return "Not Found";
        case 405: return "Method Not Allowed";
        case 409: return "Conflict";
        case 500: return "Internal Server Error";
        case 503: return "Service Unavailable";
        default: return "Response";
    }
}

static const char *response_headers(int32_t status, Text *media, Text *body, int allow,
                                    char *headers,
                                    size_t size, int *length_out) {
    if (status < 200 || status > 599) return "Invalid HTTP response status.";
    if (!media || !media->bytes || media->bytes > MEDIA_LIMIT || !c_string(media) ||
        !listener_visible(media->data, 1) || media->data[0] == ' ')
        return "Invalid HTTP response content type.";
    int bytes = body ? body->bytes : 0;
    if (bytes > PAYLOAD_LIMIT) return "HTTP response body exceeds 8 MiB.";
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
                     "HTTP/1.1 %d %s\r\nContent-Type: %s\r\n%s%sConnection: %s\r\n\r\n",
                     status, listener_reason(status), media->data, length, methods,
                     allow & REUSE_RESPONSE ? "keep-alive" : "close");
    if (n < 0 || (size_t)n >= size) return "Cannot format HTTP response.";
    *length_out = n;
    return NULL;
}

static const char *listener_reply(Listener *client, int32_t status, Text *media, Text *body, int allow) {
    char headers[MEDIA_LIMIT + 256];
    int n = 0, bytes = body ? body->bytes : 0;
    const char *error = response_headers(status, media, body, allow, headers, sizeof headers, &n);
    if (error) return error;
    listener_lock();
    ListenerSocket fd = client->sockets->clients[client->slot];
    listener_unlock();
    if (fd == NO_SOCKET) return "HTTP request is no longer active.";
    int64_t deadline = listener_now() + client->timeout;
    error = listener_write(fd, headers, n, deadline);
    if (!error && bytes) error = listener_write(fd, body->data, bytes, deadline);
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
    const char *error = listener_reply(client, status, media, body, allow);
    csxx_listener_stop(client);
    return error ? listener_text(error) : NULL;
}
