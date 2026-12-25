// Exercise request framing and resource lifetime without binding a TCP port.
// tools/verify_tasks.py runs this fixture on macOS and Linux under sanitizers.
#define CSXX_LISTENER 1
#include "../../runtime/csxx.c"
#include "../../runtime/tls.c"
#include "../../runtime/listener.c"
#include <assert.h>
#include <pthread.h>

static ListenerSockets limits = { .max_body = PAYLOAD_LIMIT, .body_budget = PAYLOAD_LIMIT };

static void pair(int sockets[2]) {
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) == 0);
    assert(listener_configure(sockets[0]));
    assert(listener_configure(sockets[1]));
#ifdef __APPLE__
    int enabled = 0;
    socklen_t length = sizeof enabled;
    assert(!getsockopt(sockets[0], SOL_SOCKET, SO_NOSIGPIPE, &enabled, &length) && enabled);
#endif
}

static const char *parse(const char *input, int size, Text **parts) {
    int sockets[2];
    pair(sockets);
    int64_t deadline = listener_now() + 5000;
    assert(!listener_write(sockets[0], input, size, deadline));
    assert(!shutdown(sockets[0], SHUT_WR));
    const char *error = listener_request(sockets[1], parts, deadline, &limits);
    close(sockets[0]);
    close(sockets[1]);
    return error;
}

static void framing(void) {
    static const char good[] = "POST /item?a=1 HTTP/1.1\r\nHost: localhost\r\n"
                               "Content-Type: text/plain\r\ncOntent-Length:\t3 \r\n\r\na\0b";
    Text *parts[7] = {0};
    assert(!parse(good, sizeof good - 1, parts));
    assert(!strcmp(parts[0]->data, "POST") && !strcmp(parts[1]->data, "/item?a=1"));
    assert(parts[2]->bytes == 3 && !memcmp(parts[2]->data, "a\0b", 3));
    assert(!strcmp(parts[3]->data, "text/plain"));
    assert(!parts[6]);
    static const char bearer[] = "GET / HTTP/1.1\r\nHost: local\r\n"
                                 "aUthOrization:   BeArEr abc \t\r\n\r\n";
    assert(!parse(bearer, sizeof bearer - 1, parts));
    assert(!strcmp(parts[6]->data, "BeArEr abc"));
    static const char *invalid[] = {
        "GET / HTTP/1.1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: local\r\nHost: local\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: local\r\nAuthorization:\r\nAUTHORIZATION: Bearer x\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: local\r\nTransfer-Encoding: chunked\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: local\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\nx",
        "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: -1\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 8388609\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 2\r\n\r\nx",
        "POST / HTTP/1.1\r\nHost: local\r\nContent-Length: 2\r\n\r\n\xc0\x80",
    };
    for (size_t i = 0; i < sizeof invalid / sizeof *invalid; ++i)
        assert(parse(invalid[i], (int)strlen(invalid[i]), parts));
}

static void *post(void *arg) {
    int fd = *(int *)arg;
    int64_t deadline = listener_now() + 5000;
    static const char headers[] = "POST / HTTP/1.1\r\nHost: localhost\r\n"
                                  "Content-Length: 65536\r\nExpect: 100-Continue\r\n\r\n";
    assert(!listener_write(fd, headers, sizeof headers - 1, deadline));
    static const char expected[] = "HTTP/1.1 100 Continue\r\n\r\n";
    char response[sizeof expected - 1];
    int used = 0;
    while (used < (int)sizeof response)
        assert(!listener_read(fd, response + used, (int)sizeof response - used, &used, deadline));
    assert(!memcmp(response, expected, sizeof response));
    char block[4096];
    for (int i = 0; i < 16; ++i) {
        memset(block, 'a' + i, sizeof block);
        assert(!listener_write(fd, block, sizeof block, deadline));
    }
    return NULL;
}

static void large_body(void) {
    int sockets[2];
    pair(sockets);
    pthread_t client;
    assert(!pthread_create(&client, NULL, post, sockets));
    Text *parts[7] = {0};
    assert(!listener_request(sockets[1], parts, listener_now() + 5000, &limits));
    assert(!pthread_join(client, NULL));
    assert(parts[2]->bytes == 65536);
    for (int i = 0; i < parts[2]->bytes; ++i) assert(parts[2]->data[i] == 'a' + i / 4096);
    close(sockets[0]);
    close(sockets[1]);
}

static void ownership(void) {
    int server[2], client[2];
    pair(server);
    pair(client);
    Listener *owner = listener_new(server[0], 1, 42, 16, 0, 1, PAYLOAD_LIMIT, PAYLOAD_LIMIT, 2 * PAYLOAD_LIMIT);
    Listener *first = listener_attach(owner, 0, client[0], 5000);
    Text *type = listener_text("text/plain");
    assert(csxx_listener_reply(owner, owner, 200, type, NULL, 0));
    assert(owner->sockets->clients[0] == client[0]);
    assert(csxx_listener_reply(owner, first, 200, listener_text("text/plain\r\nx: y"), NULL, 0));
    assert(owner->sockets->clients[0] == NO_SOCKET);
    close(client[1]);

    // A stale handle cannot affect a reused slot. A peer disconnect
    // produces a recoverable write failure and releases only its own slot.
    pair(client);
    Listener *second = listener_attach(owner, 0, client[0], 5000);
    assert(csxx_listener_reply(owner, first, 200, type, NULL, 0));
    assert(owner->sockets->clients[0] == client[0]);
    close(client[1]);
    assert(csxx_listener_reply(owner, second, 200, type, NULL, 0));
    assert(owner->sockets->clients[0] == NO_SOCKET);

    pair(client);
    listener_attach(owner, 0, client[0], 5000);
    csxx_gc_collect(NULL);
    assert(fcntl(server[0], F_GETFD) < 0 && errno == EBADF);
    assert(fcntl(client[0], F_GETFD) < 0 && errno == EBADF);
    close(client[1]);
    close(server[1]);
}

static void pending_responses(void) {
    int server[2], discarded[2], blocked[2], healthy[2];
    pair(server);
    pair(discarded);
    pair(blocked);
    pair(healthy);
    Listener *owner = listener_new(server[0], 1, 42, 16, 0, 1, PAYLOAD_LIMIT, PAYLOAD_LIMIT, 2 * PAYLOAD_LIMIT);
    listener_attach(owner, 0, discarded[0], 5000);
    Listener *slow = listener_attach(owner, 1, blocked[0], 10);
    Listener *ready = listener_attach(owner, 2, healthy[0], 5000);
    Frame *roots = calloc(1, sizeof(Frame) + 3 * sizeof(void *));
    assert(roots);
    roots->count = 3;
    roots->roots[0] = owner;
    roots->roots[1] = slow;
    roots->roots[2] = ready;
    csxx_gc_collect(roots);
    free(roots);
    assert(fcntl(discarded[0], F_GETFD) < 0 && errno == EBADF);
    assert(owner->sockets->clients[0] == NO_SOCKET && owner->sockets->references == 3);
    close(discarded[1]);

    // Fill a nonblocking socket to force a write timeout. The next response
    // must still succeed, including when the shorter deadline expires.
    char block[4096] = {0};
    while (send(blocked[0], block, sizeof block, MSG_NOSIGNAL) > 0) {}
    assert(listener_retry());
    Text *type = listener_text("text/plain");
    Text *error = csxx_listener_reply(owner, slow, 200, type, NULL, 0);
    assert(error && strstr(error->data, "timed out"));
    assert(owner->sockets->clients[1] == NO_SOCKET);
    close(blocked[1]);
    assert(!csxx_listener_reply(owner, ready, 204, type, NULL, 0));
    close(healthy[1]);

    // Stop may precede the collector and makes all retained contexts stale.
    pair(healthy);
    ready = listener_attach(owner, 0, healthy[0], 5000);
    csxx_listener_stop(owner);
    csxx_listener_stop(owner);
    assert(fcntl(server[0], F_GETFD) < 0 && errno == EBADF);
    assert(fcntl(healthy[0], F_GETFD) < 0 && errno == EBADF);
    assert(csxx_listener_reply(owner, ready, 200, type, NULL, 0));
    csxx_gc_collect(NULL);
    close(healthy[1]);
    close(server[1]);
}

static void binding(void) {
    struct sockaddr_in peer = { .sin_family = AF_INET };
    ListenerSockets sockets = {0};
    assert(listener_bind_address(NULL, &peer.sin_addr));
    assert(listener_peer_allowed(&sockets, &peer));
    Text *all = listener_text("0.0.0.0");
    assert(listener_bind_address(all, &peer.sin_addr) && peer.sin_addr.s_addr == INADDR_ANY);
    assert(!csxx_listen(0, 1, 0, 1, 0, HEADER_LIMIT, 0, all, NULL, NULL, 0));
    assert(!listener_bind_address(listener_text("localhost"), &peer.sin_addr));
    assert(!listener_bind_address(listener_text("::1"), &peer.sin_addr));
    assert(!listener_bind_address(listener_text("10.0.0.256"), &peer.sin_addr));
    assert(listener_bind_address(listener_text("192.0.2.1"), &peer.sin_addr));
    assert(!listener_peer_allowed(&sockets, &peer));
    sockets.remote = 1;
    assert(!listener_peer_allowed(&sockets, &peer));
    Tls *session = NULL;
    sockets.sessions = &session;
    assert(listener_peer_allowed(&sockets, &peer));
    peer.sin_family = AF_INET6;
    assert(!listener_peer_allowed(&sockets, &peer));
    csxx_gc_collect(NULL);
}

int main(void) {
    binding();
    framing();
    large_body();
    ownership();
    pending_responses();
    return 0;
}
