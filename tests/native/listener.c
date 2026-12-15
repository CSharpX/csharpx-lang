// Exercise request framing and resource lifetime without binding a TCP port.
// tools/verify_tasks.py runs this fixture on macOS and Linux under sanitizers.
#define CSXX_LISTENER 1
#include "../../runtime/csxx.c"
#include "../../runtime/listener.c"
#include <assert.h>
#include <pthread.h>

static void pair(int sockets[2]) {
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) == 0);
    assert(listener_configure(sockets[0]));
    assert(listener_configure(sockets[1]));
}

static const char *parse(const char *input, int size, Text **parts) {
    int sockets[2];
    pair(sockets);
    int64_t deadline = listener_now() + 5000;
    assert(!listener_write(sockets[0], input, size, deadline));
    assert(!shutdown(sockets[0], SHUT_WR));
    const char *error = listener_request(sockets[1], parts, deadline);
    close(sockets[0]);
    close(sockets[1]);
    return error;
}

static void framing(void) {
    static const char good[] = "POST /item?a=1 HTTP/1.1\r\nHost: localhost\r\n"
                               "Content-Type: text/plain\r\ncOntent-Length:\t3 \r\n\r\na\0b";
    Text *parts[6] = {0};
    assert(!parse(good, sizeof good - 1, parts));
    assert(!strcmp(parts[0]->data, "POST") && !strcmp(parts[1]->data, "/item?a=1"));
    assert(parts[2]->bytes == 3 && !memcmp(parts[2]->data, "a\0b", 3));
    assert(!strcmp(parts[3]->data, "text/plain"));
    static const char *invalid[] = {
        "GET / HTTP/1.1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: local\r\nHost: local\r\n\r\n",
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
    Text *parts[6] = {0};
    assert(!listener_request(sockets[1], parts, listener_now() + 5000));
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
    Listener *owner = allocate(sizeof(Listener), GC_LISTENER);
    owner->server = server[0];
    owner->client = client[0];
    owner->timeout = 5000;
    strcpy(owner->id, "active");
    Text *id = listener_text("active");
    Text *type = listener_text("text/plain");
    assert(csxx_listener_reply(owner, listener_text("old"), 200, type, NULL));
    assert(owner->client == client[0]);
    assert(csxx_listener_reply(owner, id, 200, listener_text("text/plain\r\nx: y"), NULL));
    assert(owner->client == NO_SOCKET);
    close(client[1]);

    // A peer disconnect must produce a recoverable write failure.
    pair(client);
    owner->client = client[0];
    close(client[1]);
    assert(csxx_listener_reply(owner, id, 200, type, NULL));
    assert(owner->client == NO_SOCKET);

    pair(client);
    owner->client = client[0];
    csxx_gc_collect(NULL);
    assert(fcntl(server[0], F_GETFD) < 0 && errno == EBADF);
    assert(fcntl(client[0], F_GETFD) < 0 && errno == EBADF);
    close(client[1]);
    close(server[1]);
}

int main(void) {
    framing();
    large_body();
    ownership();
    return 0;
}
