// Native OS & Systems runtime for CSharpX:
// 1. Raw sockets (IPv4/IPv6 TCP, UDP, and AF_UNIX domain sockets on Linux, macOS, and Windows 10+)
// 2. Cross-platform Named Pipes (Win32 CreateNamedPipeW/CreateFileW on Windows; AF_UNIX on POSIX)
// 3. Interactive streaming child processes (Process.Start with redirected stdin/stdout/stderr pipes)
// 4. Zero-copy MemoryMappedFile, extended OS file ops (stat/chmod/symlinks/hardlinks), and Win32 Registry.

#ifndef CSXX_WASM_FREESTANDING

#ifdef _WIN32
#include <winreg.h>
typedef SOCKET CsxxOsSocket;
typedef int CsxxSockLen;
#define CSXX_BAD_SOCK INVALID_SOCKET
#define CSXX_CLOSE_SOCK closesocket
struct csxx_sockaddr_un {
    unsigned short sun_family;
    char sun_path[108];
};
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
typedef int CsxxOsSocket;
typedef socklen_t CsxxSockLen;
#define CSXX_BAD_SOCK (-1)
#define CSXX_CLOSE_SOCK close
#endif

static volatile char csxx_os_spinlock;
static void csxx_os_lock(void) {
    while (__atomic_test_and_set(&csxx_os_spinlock, __ATOMIC_ACQUIRE)) {}
}
static void csxx_os_unlock(void) {
    __atomic_clear(&csxx_os_spinlock, __ATOMIC_RELEASE);
}

static void csxx_os_sleep_ms(int32_t ms) {
    if (ms <= 0) return;
#ifdef _WIN32
    Sleep((DWORD)ms);
#else
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (long)(ms % 1000) * 1000000L;
    while (nanosleep(&ts, &ts) < 0 && errno == EINTR) {}
#endif
}

static int32_t csxx_last_sock_err(void) {
#ifdef _WIN32
    int e = WSAGetLastError();
    return e != 0 ? (int32_t)e : 10054;
#else
    int e = errno;
    return e != 0 ? (int32_t)e : EIO;
#endif
}

static int32_t csxx_last_os_err(void) {
#ifdef _WIN32
    DWORD e = GetLastError();
    return e != 0 ? (int32_t)e : 1;
#else
    int e = errno;
    return e != 0 ? (int32_t)e : EIO;
#endif
}

static void csxx_net_once(void) {
    static atomic_int ready = 0;
    if (atomic_load_explicit(&ready, memory_order_acquire) == 2) return;
    csxx_os_lock();
    if (atomic_load_explicit(&ready, memory_order_relaxed) == 0) {
#ifdef _WIN32
        WSADATA wsa;
        (void)WSAStartup(MAKEWORD(2, 2), &wsa);
#else
        signal(SIGPIPE, SIG_IGN);
#endif
        atomic_store_explicit(&ready, 2, memory_order_release);
    }
    csxx_os_unlock();
}

static void csxx_sock_prepare_fd(CsxxOsSocket s) {
#if defined(__APPLE__) && defined(SO_NOSIGPIPE)
    int one = 1;
    (void)setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
#else
    (void)s;
#endif
}

void *csxx_sock_err_text(int32_t err) {
#ifdef _WIN32
    wchar_t wbuf[512];
    DWORD len = FormatMessageW(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        NULL, (DWORD)err, 0, wbuf, 512, NULL);
    while (len > 0 && (wbuf[len - 1] == L'\r' || wbuf[len - 1] == L'\n' || wbuf[len - 1] == L' ')) {
        len--;
    }
    if (len > 0) return from_wide(wbuf, (int)len);
    char fb[64];
    int n = snprintf(fb, sizeof fb, "Socket error %d", (int)err);
    return csxx_string(fb, n > 0 ? n : 12);
#else
    char buf[256];
    const char *msg = strerror((int)err);
    if (!msg || !*msg) {
        int n = snprintf(buf, sizeof buf, "Socket error %d", (int)err);
        return csxx_string(buf, n > 0 ? n : 12);
    }
    Text *t = decode_utf8(msg, (int64_t)strlen(msg), 0);
    return t ? t : csxx_string("Socket error", 12);
#endif
}

// ============================================================================
// 1. Raw Sockets (System.Net.Sockets)
// ============================================================================

#define CSXX_MAX_SOCKETS 16384

typedef struct {
    int used;
    CsxxOsSocket fd;
    int32_t af;
    int32_t stype;
    int32_t proto;
    int32_t connected;
    char unix_bound_path[256];
} CsxxSockSlot;

static CsxxSockSlot *csxx_sockets[CSXX_MAX_SOCKETS];
static int32_t csxx_sock_next = 1;

static int64_t csxx_sock_alloc_slot(CsxxOsSocket fd, int32_t af, int32_t stype, int32_t proto, int32_t connected) {
    csxx_os_lock();
    int32_t chosen = -1;
    for (int32_t step = 0; step < CSXX_MAX_SOCKETS - 1; ++step) {
        int32_t idx = ((csxx_sock_next - 1 + step) % (CSXX_MAX_SOCKETS - 1)) + 1;
        if (!csxx_sockets[idx] || !csxx_sockets[idx]->used) {
            chosen = idx;
            csxx_sock_next = (idx % (CSXX_MAX_SOCKETS - 1)) + 1;
            break;
        }
    }
    if (chosen < 0) {
        csxx_os_unlock();
        CSXX_CLOSE_SOCK(fd);
        FAIL("Socket handle table capacity exceeded");
        return 0;
    }
    if (!csxx_sockets[chosen]) {
        csxx_sockets[chosen] = calloc(1, sizeof(CsxxSockSlot));
        if (!csxx_sockets[chosen]) {
            csxx_os_unlock();
            CSXX_CLOSE_SOCK(fd);
            FAIL("out of memory");
            return 0;
        }
    }
    CsxxSockSlot *slot = csxx_sockets[chosen];
    memset(slot, 0, sizeof(*slot));
    slot->used = 1;
    slot->fd = fd;
    slot->af = af;
    slot->stype = stype;
    slot->proto = proto;
    slot->connected = connected;
    csxx_os_unlock();
    return (int64_t)chosen;
}

static int csxx_sock_get(int64_t h, CsxxOsSocket *out_fd, int32_t *out_af) {
    if (h <= 0 || h >= CSXX_MAX_SOCKETS) return 0;
    csxx_os_lock();
    CsxxSockSlot *slot = csxx_sockets[h];
    if (!slot || !slot->used || slot->fd == CSXX_BAD_SOCK) {
        csxx_os_unlock();
        return 0;
    }
    *out_fd = slot->fd;
    if (out_af) *out_af = slot->af;
    csxx_os_unlock();
    return 1;
}

static int csxx_map_af(int32_t af) {
    if (af == 1) return AF_UNIX;
    if (af == 2) return AF_INET;
    if (af == 23) return AF_INET6;
    return -1;
}

static int csxx_resolve_ip_sockaddr(
    int os_af,
    const char *host,
    int32_t port,
    int for_bind,
    struct sockaddr_storage *out_ss,
    CsxxSockLen *out_len)
{
    memset(out_ss, 0, sizeof(*out_ss));
    if (port < 0 || port > 65535) return -1;

    if (!host || !*host || strcmp(host, "0.0.0.0") == 0) {
        if (os_af == AF_INET) {
            struct sockaddr_in *s4 = (struct sockaddr_in *)out_ss;
            s4->sin_family = AF_INET;
            s4->sin_port = htons((uint16_t)port);
            s4->sin_addr.s_addr = htonl(for_bind ? INADDR_ANY : INADDR_LOOPBACK);
            *out_len = (CsxxSockLen)sizeof(*s4);
            return 0;
        }
    }
    if ((!host || !*host || strcmp(host, "::") == 0) && os_af == AF_INET6) {
        struct sockaddr_in6 *s6 = (struct sockaddr_in6 *)out_ss;
        s6->sin6_family = AF_INET6;
        s6->sin6_port = htons((uint16_t)port);
        s6->sin6_addr = for_bind ? in6addr_any : in6addr_loopback;
        *out_len = (CsxxSockLen)sizeof(*s6);
        return 0;
    }

    if (os_af == AF_INET) {
        struct sockaddr_in *s4 = (struct sockaddr_in *)out_ss;
        if (inet_pton(AF_INET, host, &s4->sin_addr) == 1) {
            s4->sin_family = AF_INET;
            s4->sin_port = htons((uint16_t)port);
            *out_len = (CsxxSockLen)sizeof(*s4);
            return 0;
        }
    } else if (os_af == AF_INET6) {
        struct sockaddr_in6 *s6 = (struct sockaddr_in6 *)out_ss;
        if (inet_pton(AF_INET6, host, &s6->sin6_addr) == 1) {
            s6->sin6_family = AF_INET6;
            s6->sin6_port = htons((uint16_t)port);
            *out_len = (CsxxSockLen)sizeof(*s6);
            return 0;
        }
    }

    char port_str[16];
    snprintf(port_str, sizeof port_str, "%d", (int)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = os_af;
    if (for_bind) hints.ai_flags = AI_PASSIVE;
    struct addrinfo *res = NULL;
    if (getaddrinfo(host, port_str, &hints, &res) != 0 || !res) {
        if (res) freeaddrinfo(res);
        return -1;
    }
    memcpy(out_ss, res->ai_addr, (size_t)res->ai_addrlen);
    *out_len = (CsxxSockLen)res->ai_addrlen;
    freeaddrinfo(res);
    return 0;
}

int64_t csxx_sock_create(int32_t af, int32_t stype, int32_t proto, int32_t *out_err) {
    csxx_net_once();
    *out_err = 0;
    int os_af = csxx_map_af(af);
    int os_type = stype == 1 ? SOCK_STREAM : (stype == 2 ? SOCK_DGRAM : -1);
    int os_proto = 0;
    if (af != 1) {
        if (proto == 6) os_proto = IPPROTO_TCP;
        else if (proto == 17) os_proto = IPPROTO_UDP;
        else if (proto == 0) os_proto = 0;
        else os_proto = -1;
    }
    if (os_af < 0 || os_type < 0 || os_proto < 0) {
#ifdef _WIN32
        *out_err = WSAEINVAL;
#else
        *out_err = EINVAL;
#endif
        return 0;
    }
    CsxxOsSocket fd = socket(os_af, os_type, os_proto);
    if (fd == CSXX_BAD_SOCK) {
        *out_err = csxx_last_sock_err();
        return 0;
    }
    csxx_sock_prepare_fd(fd);
    return csxx_sock_alloc_slot(fd, af, stype, proto, 0);
}

int32_t csxx_sock_bind_ip(int64_t h, void *host_obj, int32_t port) {
    const Text *host = (const Text *)host_obj;
    CsxxOsSocket fd;
    int32_t af = 0;
    if (!csxx_sock_get(h, &fd, &af)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    int os_af = csxx_map_af(af);
    if (os_af != AF_INET && os_af != AF_INET6) {
#ifdef _WIN32
        return WSAEAFNOSUPPORT;
#else
        return EAFNOSUPPORT;
#endif
    }
    const char *hstr = (host && host->bytes > 0) ? host->data : NULL;
    struct sockaddr_storage ss;
    CsxxSockLen slen = 0;
    if (csxx_resolve_ip_sockaddr(os_af, hstr, port, 1, &ss, &slen) != 0) {
#ifdef _WIN32
        return WSAEINVAL;
#else
        return EINVAL;
#endif
    }
    if (bind(fd, (struct sockaddr *)&ss, slen) != 0) {
        return csxx_last_sock_err();
    }
    return 0;
}

static int csxx_fill_unix_addr(const Text *path,
#ifdef _WIN32
                               struct csxx_sockaddr_un *su,
#else
                               struct sockaddr_un *su,
#endif
                               CsxxSockLen *out_len)
{
    if (!path || path->bytes <= 0 || memchr(path->data, '\0', (size_t)path->bytes)) return -1;
    memset(su, 0, sizeof(*su));
    if ((size_t)path->bytes >= sizeof(su->sun_path)) return -1;
    su->sun_family = AF_UNIX;
    memcpy(su->sun_path, path->data, (size_t)path->bytes);
    su->sun_path[path->bytes] = '\0';
    *out_len = (CsxxSockLen)sizeof(*su);
    return 0;
}

int32_t csxx_sock_bind_unix(int64_t h, void *path_obj) {
    const Text *path = (const Text *)path_obj;
    CsxxOsSocket fd;
    int32_t af = 0;
    if (!csxx_sock_get(h, &fd, &af)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    if (af != 1) {
#ifdef _WIN32
        return WSAEAFNOSUPPORT;
#else
        return EAFNOSUPPORT;
#endif
    }
#ifdef _WIN32
    struct csxx_sockaddr_un su;
#else
    struct sockaddr_un su;
#endif
    CsxxSockLen slen = 0;
    if (csxx_fill_unix_addr(path, &su, &slen) != 0) {
#ifdef _WIN32
        return WSAEINVAL;
#else
        return EINVAL;
#endif
    }
    if (bind(fd, (struct sockaddr *)&su, slen) != 0) {
        return csxx_last_sock_err();
    }
    return 0;
}

int32_t csxx_sock_listen(int64_t h, int32_t backlog) {
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    if (backlog <= 0) backlog = 128;
    if (listen(fd, backlog) != 0) return csxx_last_sock_err();
    return 0;
}

int32_t csxx_sock_connect_ip(int64_t h, void *host_obj, int32_t port) {
    const Text *host = (const Text *)host_obj;
    CsxxOsSocket fd;
    int32_t af = 0;
    if (!csxx_sock_get(h, &fd, &af)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    int os_af = csxx_map_af(af);
    if (os_af != AF_INET && os_af != AF_INET6) {
#ifdef _WIN32
        return WSAEAFNOSUPPORT;
#else
        return EAFNOSUPPORT;
#endif
    }
    const char *hstr = (host && host->bytes > 0) ? host->data : "127.0.0.1";
    struct sockaddr_storage ss;
    CsxxSockLen slen = 0;
    if (csxx_resolve_ip_sockaddr(os_af, hstr, port, 0, &ss, &slen) != 0) {
#ifdef _WIN32
        return WSAHOST_NOT_FOUND;
#else
        return EINVAL;
#endif
    }
    if (connect(fd, (struct sockaddr *)&ss, slen) != 0) {
        return csxx_last_sock_err();
    }
    csxx_os_lock();
    if (csxx_sockets[h] && csxx_sockets[h]->used) csxx_sockets[h]->connected = 1;
    csxx_os_unlock();
    return 0;
}

int32_t csxx_sock_connect_unix(int64_t h, void *path_obj) {
    const Text *path = (const Text *)path_obj;
    CsxxOsSocket fd;
    int32_t af = 0;
    if (!csxx_sock_get(h, &fd, &af)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    if (af != 1) {
#ifdef _WIN32
        return WSAEAFNOSUPPORT;
#else
        return EAFNOSUPPORT;
#endif
    }
#ifdef _WIN32
    struct csxx_sockaddr_un su;
#else
    struct sockaddr_un su;
#endif
    CsxxSockLen slen = 0;
    if (csxx_fill_unix_addr(path, &su, &slen) != 0) {
#ifdef _WIN32
        return WSAEINVAL;
#else
        return EINVAL;
#endif
    }
    if (connect(fd, (struct sockaddr *)&su, slen) != 0) {
        return csxx_last_sock_err();
    }
    csxx_os_lock();
    if (csxx_sockets[h] && csxx_sockets[h]->used) csxx_sockets[h]->connected = 1;
    csxx_os_unlock();
    return 0;
}

int64_t csxx_sock_accept(int64_t h, int32_t *out_err) {
    *out_err = 0;
    CsxxOsSocket fd;
    int32_t af = 0;
    if (!csxx_sock_get(h, &fd, &af)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    struct sockaddr_storage peer;
    CsxxSockLen plen = (CsxxSockLen)sizeof(peer);
    CsxxOsSocket cfd = accept(fd, (struct sockaddr *)&peer, &plen);
    if (cfd == CSXX_BAD_SOCK) {
        *out_err = csxx_last_sock_err();
        return 0;
    }
    csxx_sock_prepare_fd(cfd);
    int32_t proto = af == 1 ? 0 : 6;
    return csxx_sock_alloc_slot(cfd, af, 1, proto, 1);
}

int32_t csxx_sock_send_raw(int64_t h, const void *buf, int32_t len, int32_t *out_err) {
    *out_err = 0;
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return -1;
    }
    if (len == 0) return 0;
    int flags = 0;
#if !defined(_WIN32) && defined(MSG_NOSIGNAL)
    flags |= MSG_NOSIGNAL;
#endif
#ifdef _WIN32
    int n = send(fd, (const char *)buf, (int)len, flags);
#else
    ssize_t n;
    do {
        n = send(fd, buf, (size_t)len, flags);
    } while (n < 0 && errno == EINTR);
#endif
    if (n < 0) {
        *out_err = csxx_last_sock_err();
        return -1;
    }
    return (int32_t)n;
}

int32_t csxx_sock_recv_raw(int64_t h, void *buf, int32_t len, int32_t *out_err) {
    *out_err = 0;
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return -1;
    }
    if (len == 0) return 0;
#ifdef _WIN32
    int n = recv(fd, (char *)buf, (int)len, 0);
#else
    ssize_t n;
    do {
        n = recv(fd, buf, (size_t)len, 0);
    } while (n < 0 && errno == EINTR);
#endif
    if (n < 0) {
        *out_err = csxx_last_sock_err();
        return -1;
    }
    if (n == 0) {
        csxx_os_lock();
        if (csxx_sockets[h] && csxx_sockets[h]->used) csxx_sockets[h]->connected = 0;
        csxx_os_unlock();
    }
    return (int32_t)n;
}

int32_t csxx_sock_send_arr(int64_t h, void *arr_obj, int32_t offset, int32_t count, int32_t *out_err) {
    Array *arr = (Array *)arr_obj;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null socket buffer");
        return -1;
    }
    const unsigned char *base = (const unsigned char *)array_storage(arr)->data;
    return csxx_sock_send_raw(h, base + offset, count, out_err);
}

int32_t csxx_sock_recv_arr(int64_t h, void *arr_obj, int32_t offset, int32_t count, int32_t *out_err) {
    Array *arr = (Array *)arr_obj;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null socket buffer");
        return -1;
    }
    unsigned char *base = (unsigned char *)array_storage(arr)->data;
    return csxx_sock_recv_raw(h, base + offset, count, out_err);
}

int32_t csxx_sock_sendto_arr(int64_t h, void *arr_obj, int32_t offset, int32_t count, void *host_obj, int32_t port, int32_t *out_err) {
    *out_err = 0;
    Array *arr = (Array *)arr_obj;
    const Text *host = (const Text *)host_obj;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null socket buffer");
        return -1;
    }
    CsxxOsSocket fd;
    int32_t af = 0;
    if (!csxx_sock_get(h, &fd, &af)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return -1;
    }
    int os_af = csxx_map_af(af);
    struct sockaddr_storage ss;
    CsxxSockLen slen = 0;
    const char *hstr = (host && host->bytes > 0) ? host->data : "127.0.0.1";
    if (csxx_resolve_ip_sockaddr(os_af, hstr, port, 0, &ss, &slen) != 0) {
#ifdef _WIN32
        *out_err = WSAEINVAL;
#else
        *out_err = EINVAL;
#endif
        return -1;
    }
    const unsigned char *ptr = (const unsigned char *)array_storage(arr)->data + offset;
    int flags = 0;
#if !defined(_WIN32) && defined(MSG_NOSIGNAL)
    flags |= MSG_NOSIGNAL;
#endif
#ifdef _WIN32
    int n = sendto(fd, (const char *)ptr, (int)count, flags, (struct sockaddr *)&ss, slen);
#else
    ssize_t n;
    do {
        n = sendto(fd, ptr, (size_t)count, flags, (struct sockaddr *)&ss, slen);
    } while (n < 0 && errno == EINTR);
#endif
    if (n < 0) {
        *out_err = csxx_last_sock_err();
        return -1;
    }
    return (int32_t)n;
}

int32_t csxx_sock_recvfrom_arr(int64_t h, void *arr_obj, int32_t offset, int32_t count, void *out_ep_arr, int32_t *out_port, int32_t *out_err) {
    *out_err = 0;
    *out_port = 0;
    Array *arr = (Array *)arr_obj;
    Array *ep_arr = (Array *)out_ep_arr;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null socket buffer");
        return -1;
    }
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return -1;
    }
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof ss);
    CsxxSockLen slen = (CsxxSockLen)sizeof(ss);
    unsigned char *ptr = (unsigned char *)array_storage(arr)->data + offset;
#ifdef _WIN32
    int n = recvfrom(fd, (char *)ptr, (int)count, 0, (struct sockaddr *)&ss, &slen);
#else
    ssize_t n;
    do {
        n = recvfrom(fd, ptr, (size_t)count, 0, (struct sockaddr *)&ss, &slen);
    } while (n < 0 && errno == EINTR);
#endif
    if (n < 0) {
        *out_err = csxx_last_sock_err();
        return -1;
    }
    char ipbuf[128] = {0};
    if (ss.ss_family == AF_INET) {
        struct sockaddr_in *s4 = (struct sockaddr_in *)&ss;
        inet_ntop(AF_INET, &s4->sin_addr, ipbuf, sizeof ipbuf);
        *out_port = (int32_t)ntohs(s4->sin_port);
    } else if (ss.ss_family == AF_INET6) {
        struct sockaddr_in6 *s6 = (struct sockaddr_in6 *)&ss;
        inet_ntop(AF_INET6, &s6->sin6_addr, ipbuf, sizeof ipbuf);
        *out_port = (int32_t)ntohs(s6->sin6_port);
    }
    if (ep_arr && ep_arr->length >= 1) {
        *(Text **)csxx_at(ep_arr, 0, sizeof(Text *)) = csxx_string(ipbuf, (int64_t)strlen(ipbuf));
    }
    return (int32_t)n;
}

int32_t csxx_sock_setopt(int64_t h, int32_t opt, int32_t val) {
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    if (opt == 1) { // NoDelay
        int flag = val ? 1 : 0;
        if (setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&flag, sizeof flag) != 0)
            return csxx_last_sock_err();
        return 0;
    }
    if (opt == 2) { // ReuseAddress
        int flag = val ? 1 : 0;
        if (setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&flag, sizeof flag) != 0)
            return csxx_last_sock_err();
        return 0;
    }
    if (opt == 3 || opt == 4) { // ReceiveTimeout (3) / SendTimeout (4)
        int sopt = opt == 3 ? SO_RCVTIMEO : SO_SNDTIMEO;
        int32_t ms = val < 0 ? 0 : val;
#ifdef _WIN32
        DWORD tv = (DWORD)ms;
        if (setsockopt(fd, SOL_SOCKET, sopt, (const char *)&tv, sizeof tv) != 0)
            return csxx_last_sock_err();
#else
        struct timeval tv;
        tv.tv_sec = ms / 1000;
        tv.tv_usec = (ms % 1000) * 1000;
        if (setsockopt(fd, SOL_SOCKET, sopt, &tv, sizeof tv) != 0)
            return csxx_last_sock_err();
#endif
        return 0;
    }
    if (opt == 5) { // DualMode (IPV6_V6ONLY = !val)
        int v6only = val ? 0 : 1;
        if (setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, (const char *)&v6only, sizeof v6only) != 0)
            return csxx_last_sock_err();
        return 0;
    }
    return 0;
}

int32_t csxx_sock_info(int64_t h, int32_t kind) {
    if (kind == 0) {
        if (h <= 0 || h >= CSXX_MAX_SOCKETS) return 0;
        csxx_os_lock();
        int32_t c = (csxx_sockets[h] && csxx_sockets[h]->used) ? csxx_sockets[h]->connected : 0;
        csxx_os_unlock();
        return c;
    }
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
    if (kind == 1 || kind == 2) {
        struct sockaddr_storage ss;
        memset(&ss, 0, sizeof ss);
        CsxxSockLen slen = (CsxxSockLen)sizeof(ss);
        int rc = (kind == 1)
            ? getsockname(fd, (struct sockaddr *)&ss, &slen)
            : getpeername(fd, (struct sockaddr *)&ss, &slen);
        if (rc != 0) return 0;
        if (ss.ss_family == AF_INET) return (int32_t)ntohs(((struct sockaddr_in *)&ss)->sin_port);
        if (ss.ss_family == AF_INET6) return (int32_t)ntohs(((struct sockaddr_in6 *)&ss)->sin6_port);
        return 0;
    }
    if (kind == 3) { // Available
#ifdef _WIN32
        u_long avail = 0;
        if (ioctlsocket(fd, FIONREAD, &avail) != 0) return 0;
        return avail > INT32_MAX ? INT32_MAX : (int32_t)avail;
#else
        int avail = 0;
        if (ioctl(fd, FIONREAD, &avail) != 0 || avail < 0) return 0;
        return (int32_t)avail;
#endif
    }
    return 0;
}

void *csxx_sock_addr_text(int64_t h, int32_t peer) {
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return NULL;
    }
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof ss);
    CsxxSockLen slen = (CsxxSockLen)sizeof(ss);
    int rc = peer
        ? getpeername(fd, (struct sockaddr *)&ss, &slen)
        : getsockname(fd, (struct sockaddr *)&ss, &slen);
    if (rc != 0) return csxx_string("", 0);
    char buf[128] = {0};
    if (ss.ss_family == AF_INET) {
        inet_ntop(AF_INET, &((struct sockaddr_in *)&ss)->sin_addr, buf, sizeof buf);
        return csxx_string(buf, (int64_t)strlen(buf));
    }
    if (ss.ss_family == AF_INET6) {
        inet_ntop(AF_INET6, &((struct sockaddr_in6 *)&ss)->sin6_addr, buf, sizeof buf);
        return csxx_string(buf, (int64_t)strlen(buf));
    }
    if (ss.ss_family == AF_UNIX) {
#ifdef _WIN32
        const char *p = ((struct csxx_sockaddr_un *)&ss)->sun_path;
#else
        const char *p = ((struct sockaddr_un *)&ss)->sun_path;
#endif
        Text *t = decode_utf8(p, (int64_t)strlen(p), 0);
        return t ? t : csxx_string("", 0);
    }
    return csxx_string("", 0);
}

int32_t csxx_sock_shutdown(int64_t h, int32_t how) {
    CsxxOsSocket fd;
    if (!csxx_sock_get(h, &fd, NULL)) {
        runtime_fault(FAULT_DISPOSED, "Socket is disposed");
        return 0;
    }
#ifdef _WIN32
    int os_how = how == 0 ? SD_RECEIVE : (how == 1 ? SD_SEND : SD_BOTH);
#else
    int os_how = how == 0 ? SHUT_RD : (how == 1 ? SHUT_WR : SHUT_RDWR);
#endif
    if (shutdown(fd, os_how) != 0) return csxx_last_sock_err();
    return 0;
}

void csxx_sock_close(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_SOCKETS) return;
    CsxxOsSocket fd = CSXX_BAD_SOCK;
    csxx_os_lock();
    CsxxSockSlot *slot = csxx_sockets[h];
    if (slot && slot->used) {
        fd = slot->fd;
        slot->fd = CSXX_BAD_SOCK;
        slot->used = 0;
        slot->connected = 0;
    }
    csxx_os_unlock();
    if (fd != CSXX_BAD_SOCK) {
        CSXX_CLOSE_SOCK(fd);
    }
}

// ============================================================================
// 2. Cross-Platform Named Pipes (System.IO.Pipes)
// ============================================================================

#define CSXX_MAX_PIPES 4096

typedef struct {
    int used;
    int is_server;
    int32_t direction; // 1=In, 2=Out, 3=InOut
    int32_t connected;
#ifdef _WIN32
    HANDLE handle;
    wchar_t win_path[512];
#else
    int listen_fd;
    int stream_fd;
    char unix_path[256];
#endif
} CsxxPipeSlot;

static CsxxPipeSlot *csxx_pipes[CSXX_MAX_PIPES];
static int32_t csxx_pipe_next = 1;

static int64_t csxx_pipe_alloc_slot(CsxxPipeSlot **out_slot) {
    csxx_os_lock();
    int32_t chosen = -1;
    for (int32_t step = 0; step < CSXX_MAX_PIPES - 1; ++step) {
        int32_t idx = ((csxx_pipe_next - 1 + step) % (CSXX_MAX_PIPES - 1)) + 1;
        if (!csxx_pipes[idx] || !csxx_pipes[idx]->used) {
            chosen = idx;
            csxx_pipe_next = (idx % (CSXX_MAX_PIPES - 1)) + 1;
            break;
        }
    }
    if (chosen < 0) {
        csxx_os_unlock();
        FAIL("NamedPipe handle table capacity exceeded");
        return 0;
    }
    if (!csxx_pipes[chosen]) {
        csxx_pipes[chosen] = calloc(1, sizeof(CsxxPipeSlot));
        if (!csxx_pipes[chosen]) {
            csxx_os_unlock();
            FAIL("out of memory");
            return 0;
        }
    }
    CsxxPipeSlot *slot = csxx_pipes[chosen];
    memset(slot, 0, sizeof(*slot));
    slot->used = 1;
#ifdef _WIN32
    slot->handle = INVALID_HANDLE_VALUE;
#else
    slot->listen_fd = -1;
    slot->stream_fd = -1;
#endif
    *out_slot = slot;
    csxx_os_unlock();
    return (int64_t)chosen;
}

#ifndef _WIN32
static int csxx_build_posix_pipe_path(const Text *name, char *out_buf, size_t cap) {
    if (!name || name->bytes <= 0 || memchr(name->data, '\0', (size_t)name->bytes)) return -1;
    int n;
    if (memchr(name->data, '/', (size_t)name->bytes)) {
        n = snprintf(out_buf, cap, "%s", name->data);
    } else {
        n = snprintf(out_buf, cap, "/tmp/CoreFxPipe_%s", name->data);
    }
    if (n <= 0 || (size_t)n >= cap || (size_t)n >= sizeof(((struct sockaddr_un *)0)->sun_path)) {
        return -1;
    }
    return 0;
}
#endif

int64_t csxx_pipe_create_server(void *name_obj, int32_t direction, int32_t max_instances) {
    const Text *name = (const Text *)name_obj;
    if (!name || name->bytes <= 0 || memchr(name->data, '\0', (size_t)name->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid pipe name");
        return 0;
    }
    if (direction < 1 || direction > 3) {
        runtime_fault(FAULT_RANGE, "invalid PipeDirection");
        return 0;
    }
    if (max_instances != -1 && (max_instances < 1 || max_instances > 254)) {
        runtime_fault(FAULT_RANGE, "invalid maxNumberOfServerInstances");
        return 0;
    }
#ifdef _WIN32
    char full_utf8[512];
    int n = strncmp(name->data, "\\\\.\\pipe\\", 9) == 0
        ? snprintf(full_utf8, sizeof full_utf8, "%s", name->data)
        : snprintf(full_utf8, sizeof full_utf8, "\\\\.\\pipe\\%s", name->data);
    if (n <= 0 || (size_t)n >= sizeof full_utf8) {
        runtime_fault(FAULT_ARGUMENT, "pipe name too long");
        return 0;
    }
    Text *full_t = csxx_string(full_utf8, n);
    wchar_t *wpath = to_wide(full_t);
    DWORD open_mode = direction == 1 ? PIPE_ACCESS_INBOUND
        : (direction == 2 ? PIPE_ACCESS_OUTBOUND : PIPE_ACCESS_DUPLEX);
    DWORD max_inst = (max_instances == -1) ? PIPE_UNLIMITED_INSTANCES : (DWORD)max_instances;
    HANDLE hPipe = CreateNamedPipeW(
        wpath,
        open_mode,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
        max_inst,
        65536,
        65536,
        0,
        NULL);
    if (hPipe == INVALID_HANDLE_VALUE) {
        free(wpath);
        runtime_fault(FAULT_IO, "cannot create named pipe server");
        return 0;
    }
    CsxxPipeSlot *slot = NULL;
    int64_t id = csxx_pipe_alloc_slot(&slot);
    slot->is_server = 1;
    slot->direction = direction;
    slot->connected = 0;
    slot->handle = hPipe;
    wcsncpy(slot->win_path, wpath, 511);
    slot->win_path[511] = L'\0';
    free(wpath);
    return id;
#else
    csxx_net_once();
    char path[256];
    if (csxx_build_posix_pipe_path(name, path, sizeof path) != 0) {
        runtime_fault(FAULT_ARGUMENT, "pipe name too long");
        return 0;
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        runtime_fault(FAULT_IO, "cannot create domain socket for named pipe");
        return 0;
    }
    csxx_sock_prepare_fd(fd);
    (void)unlink(path);
    struct sockaddr_un su;
    memset(&su, 0, sizeof su);
    su.sun_family = AF_UNIX;
    strncpy(su.sun_path, path, sizeof(su.sun_path) - 1);
    if (bind(fd, (struct sockaddr *)&su, sizeof su) != 0 ||
        listen(fd, max_instances > 0 ? max_instances : 128) != 0) {
        close(fd);
        runtime_fault(FAULT_IO, "cannot bind named pipe endpoint");
        return 0;
    }
    CsxxPipeSlot *slot = NULL;
    int64_t id = csxx_pipe_alloc_slot(&slot);
    slot->is_server = 1;
    slot->direction = direction;
    slot->connected = 0;
    slot->listen_fd = fd;
    slot->stream_fd = -1;
    strncpy(slot->unix_path, path, sizeof(slot->unix_path) - 1);
    return id;
#endif
}

int32_t csxx_pipe_wait_connection(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PIPES) {
        runtime_fault(FAULT_DISPOSED, "NamedPipeServerStream is disposed");
        return -1;
    }
#ifdef _WIN32
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    HANDLE hp = (slot && slot->used && slot->is_server) ? slot->handle : INVALID_HANDLE_VALUE;
    csxx_os_unlock();
    if (hp == INVALID_HANDLE_VALUE) return ERROR_INVALID_HANDLE;
    BOOL ok = ConnectNamedPipe(hp, NULL);
    if (!ok) {
        DWORD err = GetLastError();
        if (err != ERROR_PIPE_CONNECTED) return (int32_t)err;
    }
    csxx_os_lock();
    if (csxx_pipes[h] && csxx_pipes[h]->used) csxx_pipes[h]->connected = 1;
    csxx_os_unlock();
    return 0;
#else
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    int lfd = (slot && slot->used && slot->is_server) ? slot->listen_fd : -1;
    csxx_os_unlock();
    if (lfd < 0) return EBADF;
    struct sockaddr_un peer;
    socklen_t plen = sizeof peer;
    int cfd;
    do {
        cfd = accept(lfd, (struct sockaddr *)&peer, &plen);
    } while (cfd < 0 && errno == EINTR);
    if (cfd < 0) return csxx_last_os_err();
    csxx_sock_prepare_fd(cfd);
    csxx_os_lock();
    if (csxx_pipes[h] && csxx_pipes[h]->used) {
        if (csxx_pipes[h]->stream_fd >= 0) close(csxx_pipes[h]->stream_fd);
        csxx_pipes[h]->stream_fd = cfd;
        csxx_pipes[h]->connected = 1;
    } else {
        close(cfd);
        csxx_os_unlock();
        return EBADF;
    }
    csxx_os_unlock();
    return 0;
#endif
}

void csxx_pipe_disconnect(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PIPES) return;
#ifdef _WIN32
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    HANDLE hp = (slot && slot->used && slot->is_server) ? slot->handle : INVALID_HANDLE_VALUE;
    if (slot && slot->used) slot->connected = 0;
    csxx_os_unlock();
    if (hp != INVALID_HANDLE_VALUE) (void)DisconnectNamedPipe(hp);
#else
    int sfd = -1;
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    if (slot && slot->used && slot->is_server) {
        sfd = slot->stream_fd;
        slot->stream_fd = -1;
        slot->connected = 0;
    }
    csxx_os_unlock();
    if (sfd >= 0) close(sfd);
#endif
}

int64_t csxx_pipe_create_client(void *server_obj, void *name_obj, int32_t direction) {
    const Text *server = (const Text *)server_obj;
    const Text *name = (const Text *)name_obj;
    if (!name || name->bytes <= 0 || memchr(name->data, '\0', (size_t)name->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid pipe name");
        return 0;
    }
    if (direction < 1 || direction > 3) {
        runtime_fault(FAULT_RANGE, "invalid PipeDirection");
        return 0;
    }
#ifdef _WIN32
    const char *srv = (server && server->bytes > 0) ? server->data : ".";
    char full_utf8[512];
    int n = strncmp(name->data, "\\\\", 2) == 0
        ? snprintf(full_utf8, sizeof full_utf8, "%s", name->data)
        : snprintf(full_utf8, sizeof full_utf8, "\\\\%s\\pipe\\%s", srv, name->data);
    if (n <= 0 || (size_t)n >= sizeof full_utf8) {
        runtime_fault(FAULT_ARGUMENT, "pipe name too long");
        return 0;
    }
    Text *full_t = csxx_string(full_utf8, n);
    wchar_t *wpath = to_wide(full_t);
    CsxxPipeSlot *slot = NULL;
    int64_t id = csxx_pipe_alloc_slot(&slot);
    slot->is_server = 0;
    slot->direction = direction;
    slot->connected = 0;
    wcsncpy(slot->win_path, wpath, 511);
    slot->win_path[511] = L'\0';
    free(wpath);
    return id;
#else
    (void)server;
    csxx_net_once();
    char path[256];
    if (csxx_build_posix_pipe_path(name, path, sizeof path) != 0) {
        runtime_fault(FAULT_ARGUMENT, "pipe name too long");
        return 0;
    }
    CsxxPipeSlot *slot = NULL;
    int64_t id = csxx_pipe_alloc_slot(&slot);
    slot->is_server = 0;
    slot->direction = direction;
    slot->connected = 0;
    strncpy(slot->unix_path, path, sizeof(slot->unix_path) - 1);
    return id;
#endif
}

// Returns 0 on success, -2 on timeout, or positive OS error code.
int32_t csxx_pipe_connect_client(int64_t h, int32_t timeout_ms) {
    if (h <= 0 || h >= CSXX_MAX_PIPES) return -1;
    int64_t start_ns = csxx_timestamp();
#ifdef _WIN32
    wchar_t wpath[512];
    int32_t direction = 3;
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    if (!slot || !slot->used || slot->is_server) {
        csxx_os_unlock();
        return ERROR_INVALID_HANDLE;
    }
    if (slot->connected) {
        csxx_os_unlock();
        return 0;
    }
    wcsncpy(wpath, slot->win_path, 511);
    wpath[511] = L'\0';
    direction = slot->direction;
    csxx_os_unlock();

    DWORD access = direction == 1 ? GENERIC_READ
        : (direction == 2 ? GENERIC_WRITE : (GENERIC_READ | GENERIC_WRITE));
    for (;;) {
        HANDLE hp = CreateFileW(wpath, access, 0, NULL, OPEN_EXISTING, 0, NULL);
        if (hp != INVALID_HANDLE_VALUE) {
            csxx_os_lock();
            if (csxx_pipes[h] && csxx_pipes[h]->used) {
                csxx_pipes[h]->handle = hp;
                csxx_pipes[h]->connected = 1;
                csxx_os_unlock();
                return 0;
            }
            csxx_os_unlock();
            CloseHandle(hp);
            return ERROR_INVALID_HANDLE;
        }
        DWORD err = GetLastError();
        if (err != ERROR_PIPE_BUSY && err != ERROR_FILE_NOT_FOUND) {
            return (int32_t)err;
        }
        if (timeout_ms >= 0) {
            int64_t elapsed_ms = (csxx_timestamp() - start_ns) / INT64_C(1000000);
            if (elapsed_ms >= (int64_t)timeout_ms) return -2;
            DWORD rem = (DWORD)((int64_t)timeout_ms - elapsed_ms);
            if (err == ERROR_PIPE_BUSY) {
                (void)WaitNamedPipeW(wpath, rem > 10 ? 10 : rem);
            } else {
                csxx_os_sleep_ms(rem > 5 ? 5 : (int32_t)rem);
            }
        } else {
            if (err == ERROR_PIPE_BUSY) (void)WaitNamedPipeW(wpath, 20);
            else csxx_os_sleep_ms(5);
        }
    }
#else
    char path[256];
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    if (!slot || !slot->used || slot->is_server) {
        csxx_os_unlock();
        return EBADF;
    }
    if (slot->connected) {
        csxx_os_unlock();
        return 0;
    }
    strncpy(path, slot->unix_path, sizeof(path) - 1);
    path[sizeof(path) - 1] = '\0';
    csxx_os_unlock();

    struct sockaddr_un su;
    memset(&su, 0, sizeof su);
    su.sun_family = AF_UNIX;
    strncpy(su.sun_path, path, sizeof(su.sun_path) - 1);

    for (;;) {
        int fd = socket(AF_UNIX, SOCK_STREAM, 0);
        if (fd < 0) return csxx_last_os_err();
        csxx_sock_prepare_fd(fd);
        if (connect(fd, (struct sockaddr *)&su, sizeof su) == 0) {
            csxx_os_lock();
            if (csxx_pipes[h] && csxx_pipes[h]->used) {
                csxx_pipes[h]->stream_fd = fd;
                csxx_pipes[h]->connected = 1;
                csxx_os_unlock();
                return 0;
            }
            csxx_os_unlock();
            close(fd);
            return EBADF;
        }
        int err = errno;
        close(fd);
        if (err != ENOENT && err != ECONNREFUSED && err != EAGAIN) {
            return err;
        }
        if (timeout_ms >= 0) {
            int64_t elapsed_ms = (csxx_timestamp() - start_ns) / INT64_C(1000000);
            if (elapsed_ms >= (int64_t)timeout_ms) return -2;
            int64_t rem = (int64_t)timeout_ms - elapsed_ms;
            csxx_os_sleep_ms(rem > 5 ? 5 : (int32_t)rem);
        } else {
            csxx_os_sleep_ms(5);
        }
    }
#endif
}

int32_t csxx_pipe_is_connected(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PIPES) return 0;
    csxx_os_lock();
    int32_t c = (csxx_pipes[h] && csxx_pipes[h]->used) ? csxx_pipes[h]->connected : 0;
    csxx_os_unlock();
    return c;
}

int32_t csxx_pipe_read_arr(int64_t h, void *arr_obj, int32_t offset, int32_t count) {
    Array *arr = (Array *)arr_obj;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null pipe buffer");
        return 0;
    }
    if (count == 0) return 0;
    unsigned char *dst = (unsigned char *)array_storage(arr)->data + offset;
#ifdef _WIN32
    csxx_os_lock();
    CsxxPipeSlot *slot = (h > 0 && h < CSXX_MAX_PIPES) ? csxx_pipes[h] : NULL;
    HANDLE hp = (slot && slot->used && slot->connected) ? slot->handle : INVALID_HANDLE_VALUE;
    csxx_os_unlock();
    if (hp == INVALID_HANDLE_VALUE) {
        runtime_fault(FAULT_IO, "Pipe is not connected.");
        return 0;
    }
    DWORD got = 0;
    if (!ReadFile(hp, dst, (DWORD)count, &got, NULL)) {
        DWORD err = GetLastError();
        if (err == ERROR_BROKEN_PIPE || err == ERROR_HANDLE_EOF) {
            csxx_os_lock();
            if (csxx_pipes[h] && csxx_pipes[h]->used) csxx_pipes[h]->connected = 0;
            csxx_os_unlock();
            return 0;
        }
        runtime_fault(FAULT_IO, "pipe read failed");
        return 0;
    }
    return (int32_t)got;
#else
    csxx_os_lock();
    CsxxPipeSlot *slot = (h > 0 && h < CSXX_MAX_PIPES) ? csxx_pipes[h] : NULL;
    int fd = (slot && slot->used && slot->connected) ? slot->stream_fd : -1;
    csxx_os_unlock();
    if (fd < 0) {
        runtime_fault(FAULT_IO, "Pipe is not connected.");
        return 0;
    }
    ssize_t n;
    do {
        n = read(fd, dst, (size_t)count);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        runtime_fault(FAULT_IO, "pipe read failed");
        return 0;
    }
    if (n == 0) {
        csxx_os_lock();
        if (csxx_pipes[h] && csxx_pipes[h]->used) csxx_pipes[h]->connected = 0;
        csxx_os_unlock();
    }
    return (int32_t)n;
#endif
}

void csxx_pipe_write_arr(int64_t h, void *arr_obj, int32_t offset, int32_t count) {
    Array *arr = (Array *)arr_obj;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null pipe buffer");
        return;
    }
    if (count == 0) return;
    const unsigned char *src = (const unsigned char *)array_storage(arr)->data + offset;
#ifdef _WIN32
    csxx_os_lock();
    CsxxPipeSlot *slot = (h > 0 && h < CSXX_MAX_PIPES) ? csxx_pipes[h] : NULL;
    HANDLE hp = (slot && slot->used && slot->connected) ? slot->handle : INVALID_HANDLE_VALUE;
    csxx_os_unlock();
    if (hp == INVALID_HANDLE_VALUE) {
        runtime_fault(FAULT_IO, "Pipe is not connected.");
        return;
    }
    int32_t sent = 0;
    while (sent < count) {
        DWORD put = 0;
        if (!WriteFile(hp, src + sent, (DWORD)(count - sent), &put, NULL)) {
            runtime_fault(FAULT_IO, "pipe write failed");
            return;
        }
        sent += (int32_t)put;
    }
#else
    csxx_os_lock();
    CsxxPipeSlot *slot = (h > 0 && h < CSXX_MAX_PIPES) ? csxx_pipes[h] : NULL;
    int fd = (slot && slot->used && slot->connected) ? slot->stream_fd : -1;
    csxx_os_unlock();
    if (fd < 0) {
        runtime_fault(FAULT_IO, "Pipe is not connected.");
        return;
    }
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags |= MSG_NOSIGNAL;
#endif
    int32_t sent = 0;
    while (sent < count) {
        ssize_t n = send(fd, src + sent, (size_t)(count - sent), flags);
        if (n < 0) {
            if (errno == EINTR) continue;
            runtime_fault(FAULT_IO, "pipe write failed");
            return;
        }
        sent += (int32_t)n;
    }
#endif
}

void csxx_pipe_flush(int64_t h) {
    // Match .NET PipeStream.Flush(): WriteFile/send already delivers bytes into
    // the kernel pipe buffer, whereas Win32 FlushFileBuffers on a named pipe
    // blocks until the peer drains every byte and deadlocks single-thread callers.
    (void)h;
}

void csxx_pipe_close(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PIPES) return;
#ifdef _WIN32
    HANDLE hp = INVALID_HANDLE_VALUE;
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    if (slot && slot->used) {
        hp = slot->handle;
        slot->handle = INVALID_HANDLE_VALUE;
        slot->used = 0;
        slot->connected = 0;
    }
    csxx_os_unlock();
    if (hp != INVALID_HANDLE_VALUE) CloseHandle(hp);
#else
    int lfd = -1, sfd = -1;
    char unlink_path[256] = {0};
    csxx_os_lock();
    CsxxPipeSlot *slot = csxx_pipes[h];
    if (slot && slot->used) {
        lfd = slot->listen_fd;
        sfd = slot->stream_fd;
        if (slot->is_server && slot->unix_path[0]) {
            strncpy(unlink_path, slot->unix_path, sizeof(unlink_path) - 1);
        }
        slot->listen_fd = -1;
        slot->stream_fd = -1;
        slot->used = 0;
        slot->connected = 0;
    }
    csxx_os_unlock();
    if (sfd >= 0) close(sfd);
    if (lfd >= 0) close(lfd);
    if (unlink_path[0]) (void)unlink(unlink_path);
#endif
}

// ============================================================================
// 3. Interactive / Streaming Child Processes (Process.Start)
// ============================================================================

#define CSXX_MAX_PROCS 2048

typedef struct {
    char *buf;
    size_t len;
    size_t cap;
    size_t pos;
    int eof;
} CsxxStreamBuf;

typedef struct {
    int used;
    int32_t pid;
    int32_t exited;
    int32_t exit_code;
    int32_t redir_flags;
#ifdef _WIN32
    HANDLE hProcess;
    HANDLE stdin_w;
    HANDLE stdout_r;
    HANDLE stderr_r;
#else
    int stdin_w;
    int stdout_r;
    int stderr_r;
#endif
    CsxxStreamBuf out_buf;
    CsxxStreamBuf err_buf;
} CsxxProcSlot;

static CsxxProcSlot *csxx_procs[CSXX_MAX_PROCS];
static int32_t csxx_proc_next = 1;

static int64_t csxx_proc_alloc_slot(CsxxProcSlot **out_slot) {
    csxx_os_lock();
    int32_t chosen = -1;
    for (int32_t step = 0; step < CSXX_MAX_PROCS - 1; ++step) {
        int32_t idx = ((csxx_proc_next - 1 + step) % (CSXX_MAX_PROCS - 1)) + 1;
        if (!csxx_procs[idx] || !csxx_procs[idx]->used) {
            chosen = idx;
            csxx_proc_next = (idx % (CSXX_MAX_PROCS - 1)) + 1;
            break;
        }
    }
    if (chosen < 0) {
        csxx_os_unlock();
        FAIL("Process handle table capacity exceeded");
        return 0;
    }
    if (!csxx_procs[chosen]) {
        csxx_procs[chosen] = calloc(1, sizeof(CsxxProcSlot));
        if (!csxx_procs[chosen]) {
            csxx_os_unlock();
            FAIL("out of memory");
            return 0;
        }
    }
    CsxxProcSlot *slot = csxx_procs[chosen];
    free(slot->out_buf.buf);
    free(slot->err_buf.buf);
    memset(slot, 0, sizeof(*slot));
    slot->used = 1;
#ifdef _WIN32
    slot->hProcess = NULL;
    slot->stdin_w = INVALID_HANDLE_VALUE;
    slot->stdout_r = INVALID_HANDLE_VALUE;
    slot->stderr_r = INVALID_HANDLE_VALUE;
#else
    slot->stdin_w = -1;
    slot->stdout_r = -1;
    slot->stderr_r = -1;
#endif
    *out_slot = slot;
    csxx_os_unlock();
    return (int64_t)chosen;
}

int64_t csxx_proc_start(void *file_obj, void *args_obj, void *cwd_obj, void *env_obj, int32_t redir_flags, int32_t *out_pid) {
    *out_pid = 0;
    const Text *file = (const Text *)file_obj;
    Array *args = (Array *)args_obj;
    const Text *cwd = (const Text *)cwd_obj;
    Array *env = (Array *)env_obj;
    if (!file || !args) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null process start argument");
        return 0;
    }
    if (!file->bytes || memchr(file->data, '\0', (size_t)file->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid process executable path");
        return 0;
    }
#ifdef _WIN32
    Buffer cmd = {0};
    append_bytes(&cmd, "\"", 1);
    append_bytes(&cmd, file->data, (size_t)file->bytes);
    append_bytes(&cmd, "\"", 1);
    for (int32_t i = 0; i < args->length; ++i) {
        const Text *a = *(Text **)csxx_at(args, i, sizeof(Text *));
        append_bytes(&cmd, " \"", 2);
        for (int32_t j = 0; a && j < a->bytes; ++j) {
            if (a->data[j] == '"') append_bytes(&cmd, "\\\"", 2);
            else append_bytes(&cmd, &a->data[j], 1);
        }
        append_bytes(&cmd, "\"", 1);
    }
    Text *cmd_t = csxx_string(cmd.data ? cmd.data : "", (int64_t)cmd.size);
    free(cmd.data);
    wchar_t *wcmd = to_wide(cmd_t);
    wchar_t *wcwd = (cwd && cwd->bytes) ? to_wide(cwd) : NULL;

    SECURITY_ATTRIBUTES sa = {sizeof(SECURITY_ATTRIBUTES), NULL, TRUE};
    HANDLE in_r = INVALID_HANDLE_VALUE, in_w = INVALID_HANDLE_VALUE;
    HANDLE out_r = INVALID_HANDLE_VALUE, out_w = INVALID_HANDLE_VALUE;
    HANDLE err_r = INVALID_HANDLE_VALUE, err_w = INVALID_HANDLE_VALUE;

    int pipe_ok = 1;
    if ((redir_flags & 1) && (!CreatePipe(&in_r, &in_w, &sa, 0) || !SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0))) pipe_ok = 0;
    if (pipe_ok && (redir_flags & 2) && (!CreatePipe(&out_r, &out_w, &sa, 0) || !SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0))) pipe_ok = 0;
    if (pipe_ok && (redir_flags & 4) && (!CreatePipe(&err_r, &err_w, &sa, 0) || !SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0))) pipe_ok = 0;
    if (!pipe_ok) {
        if (in_r != INVALID_HANDLE_VALUE) CloseHandle(in_r);
        if (in_w != INVALID_HANDLE_VALUE) CloseHandle(in_w);
        if (out_r != INVALID_HANDLE_VALUE) CloseHandle(out_r);
        if (out_w != INVALID_HANDLE_VALUE) CloseHandle(out_w);
        if (err_r != INVALID_HANDLE_VALUE) CloseHandle(err_r);
        if (err_w != INVALID_HANDLE_VALUE) CloseHandle(err_w);
        free(wcmd);
        free(wcwd);
        runtime_fault(FAULT_IO, "cannot create process pipes");
        return 0;
    }

    if (env && env->length >= 2) {
        for (int32_t i = 0; i + 1 < env->length; i += 2) {
            const Text *k = *(Text **)csxx_at(env, i, sizeof(Text *));
            const Text *v = *(Text **)csxx_at(env, i + 1, sizeof(Text *));
            if (k && k->bytes > 0) {
                wchar_t *wk = to_wide(k);
                wchar_t *wv = v ? to_wide(v) : NULL;
                SetEnvironmentVariableW(wk, wv ? wv : L"");
                free(wk);
                free(wv);
            }
        }
    }

    STARTUPINFOW si;
    ZeroMemory(&si, sizeof si);
    si.cb = sizeof si;
    if (redir_flags != 0) {
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = (redir_flags & 1) ? in_r : GetStdHandle(STD_INPUT_HANDLE);
        si.hStdOutput = (redir_flags & 2) ? out_w : GetStdHandle(STD_OUTPUT_HANDLE);
        si.hStdError = (redir_flags & 4) ? err_w : GetStdHandle(STD_ERROR_HANDLE);
    }
    PROCESS_INFORMATION pi;
    ZeroMemory(&pi, sizeof pi);
    BOOL started = CreateProcessW(NULL, wcmd, NULL, NULL, redir_flags != 0 ? TRUE : FALSE, 0, NULL, wcwd, &si, &pi);
    if (in_r != INVALID_HANDLE_VALUE) CloseHandle(in_r);
    if (out_w != INVALID_HANDLE_VALUE) CloseHandle(out_w);
    if (err_w != INVALID_HANDLE_VALUE) CloseHandle(err_w);
    free(wcmd);
    free(wcwd);
    if (!started) {
        if (in_w != INVALID_HANDLE_VALUE) CloseHandle(in_w);
        if (out_r != INVALID_HANDLE_VALUE) CloseHandle(out_r);
        if (err_r != INVALID_HANDLE_VALUE) CloseHandle(err_r);
        runtime_fault(FAULT_NOT_FOUND, "cannot start child process");
        return 0;
    }
    CloseHandle(pi.hThread);
    CsxxProcSlot *slot = NULL;
    int64_t id = csxx_proc_alloc_slot(&slot);
    slot->pid = (int32_t)pi.dwProcessId;
    slot->redir_flags = redir_flags;
    slot->hProcess = pi.hProcess;
    slot->stdin_w = in_w;
    slot->stdout_r = out_r;
    slot->stderr_r = err_r;
    *out_pid = slot->pid;
    return id;
#else
    csxx_net_once();
    int in_pipe[2] = {-1, -1}, out_pipe[2] = {-1, -1}, err_pipe[2] = {-1, -1}, status_pipe[2] = {-1, -1};
    int ok = pipe(status_pipe) == 0;
    if (ok && (redir_flags & 1)) ok = pipe(in_pipe) == 0;
    if (ok && (redir_flags & 2)) ok = pipe(out_pipe) == 0;
    if (ok && (redir_flags & 4)) ok = pipe(err_pipe) == 0;
    if (!ok) {
        if (in_pipe[0] >= 0) { close(in_pipe[0]); close(in_pipe[1]); }
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        if (err_pipe[0] >= 0) { close(err_pipe[0]); close(err_pipe[1]); }
        if (status_pipe[0] >= 0) { close(status_pipe[0]); close(status_pipe[1]); }
        runtime_fault(FAULT_IO, "cannot create process pipes");
        return 0;
    }
    fcntl(status_pipe[1], F_SETFD, FD_CLOEXEC);
    if (in_pipe[1] >= 0) fcntl(in_pipe[1], F_SETFD, FD_CLOEXEC);
    if (out_pipe[0] >= 0) fcntl(out_pipe[0], F_SETFD, FD_CLOEXEC);
    if (err_pipe[0] >= 0) fcntl(err_pipe[0], F_SETFD, FD_CLOEXEC);

    int argc_child = args->length + 1;
    char **argv_child = calloc((size_t)(argc_child + 1), sizeof(char *));
    if (!argv_child) FAIL("out of memory");
    argv_child[0] = (char *)file->data;
    for (int32_t i = 0; i < args->length; ++i) {
        const Text *a = *(Text **)csxx_at(args, i, sizeof(Text *));
        if (!a || memchr(a->data, '\0', (size_t)a->bytes)) {
            free(argv_child);
            if (in_pipe[0] >= 0) { close(in_pipe[0]); close(in_pipe[1]); }
            if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
            if (err_pipe[0] >= 0) { close(err_pipe[0]); close(err_pipe[1]); }
            close(status_pipe[0]); close(status_pipe[1]);
            runtime_fault(FAULT_ARGUMENT, "process argument contains NUL byte");
            return 0;
        }
        argv_child[i + 1] = (char *)a->data;
    }

    pid_t pid = fork();
    if (pid < 0) {
        free(argv_child);
        if (in_pipe[0] >= 0) { close(in_pipe[0]); close(in_pipe[1]); }
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        if (err_pipe[0] >= 0) { close(err_pipe[0]); close(err_pipe[1]); }
        close(status_pipe[0]); close(status_pipe[1]);
        runtime_fault(FAULT_IO, "fork failed");
        return 0;
    }
    if (pid == 0) {
        close(status_pipe[0]);
        if (in_pipe[1] >= 0) close(in_pipe[1]);
        if (out_pipe[0] >= 0) close(out_pipe[0]);
        if (err_pipe[0] >= 0) close(err_pipe[0]);
        if (cwd && cwd->bytes > 0) {
            if (chdir(cwd->data) != 0) {
                int err = errno;
                (void)write(status_pipe[1], &err, sizeof err);
                _Exit(127);
            }
        }
        if (env) {
            for (int32_t i = 0; i + 1 < env->length; i += 2) {
                const Text *k = *(Text **)csxx_at(env, i, sizeof(Text *));
                const Text *v = *(Text **)csxx_at(env, i + 1, sizeof(Text *));
                if (k && k->bytes > 0) setenv(k->data, v ? v->data : "", 1);
            }
        }
        if (in_pipe[0] >= 0) {
            while (dup2(in_pipe[0], STDIN_FILENO) < 0 && errno == EINTR) {}
            if (in_pipe[0] != STDIN_FILENO) close(in_pipe[0]);
        }
        if (out_pipe[1] >= 0) {
            while (dup2(out_pipe[1], STDOUT_FILENO) < 0 && errno == EINTR) {}
            if (out_pipe[1] != STDOUT_FILENO) close(out_pipe[1]);
        }
        if (err_pipe[1] >= 0) {
            while (dup2(err_pipe[1], STDERR_FILENO) < 0 && errno == EINTR) {}
            if (err_pipe[1] != STDERR_FILENO) close(err_pipe[1]);
        }
        execvp(file->data, argv_child);
        int err = errno;
        (void)write(status_pipe[1], &err, sizeof err);
        _Exit(127);
    }

    free(argv_child);
    if (in_pipe[0] >= 0) close(in_pipe[0]);
    if (out_pipe[1] >= 0) close(out_pipe[1]);
    if (err_pipe[1] >= 0) close(err_pipe[1]);
    close(status_pipe[1]);

    int exec_err = 0;
    ssize_t err_bytes = read(status_pipe[0], &exec_err, sizeof exec_err);
    close(status_pipe[0]);
    if (err_bytes == (ssize_t)sizeof exec_err && exec_err != 0) {
        if (in_pipe[1] >= 0) close(in_pipe[1]);
        if (out_pipe[0] >= 0) close(out_pipe[0]);
        if (err_pipe[0] >= 0) close(err_pipe[0]);
        int st = 0;
        while (waitpid(pid, &st, 0) < 0 && errno == EINTR) {}
        runtime_fault(exec_err == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "cannot execute child process");
        return 0;
    }

    CsxxProcSlot *slot = NULL;
    int64_t id = csxx_proc_alloc_slot(&slot);
    slot->pid = (int32_t)pid;
    slot->redir_flags = redir_flags;
    slot->stdin_w = in_pipe[1];
    slot->stdout_r = out_pipe[0];
    slot->stderr_r = err_pipe[0];
    *out_pid = (int32_t)pid;
    return id;
#endif
}

void csxx_proc_write_stdin(int64_t h, void *text_obj) {
    const Text *text = (const Text *)text_obj;
    if (!text) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null stdin text");
        return;
    }
    if (h <= 0 || h >= CSXX_MAX_PROCS) {
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return;
    }
#ifdef _WIN32
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    HANDLE hw = (slot && slot->used) ? slot->stdin_w : INVALID_HANDLE_VALUE;
    int redir = (slot && slot->used) ? (slot->redir_flags & 1) : 0;
    csxx_os_unlock();
    if (!redir) {
        runtime_fault(FAULT_ARGUMENT, "StandardInput has not been redirected");
        return;
    }
    if (hw == INVALID_HANDLE_VALUE) {
        runtime_fault(FAULT_IO, "StandardInput is closed");
        return;
    }
    int32_t off = 0;
    while (off < text->bytes) {
        DWORD put = 0;
        if (!WriteFile(hw, text->data + off, (DWORD)(text->bytes - off), &put, NULL)) {
            runtime_fault(FAULT_IO, "failed writing to child StandardInput");
            return;
        }
        off += (int32_t)put;
    }
#else
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    int fd = (slot && slot->used) ? slot->stdin_w : -1;
    int redir = (slot && slot->used) ? (slot->redir_flags & 1) : 0;
    csxx_os_unlock();
    if (!redir) {
        runtime_fault(FAULT_ARGUMENT, "StandardInput has not been redirected");
        return;
    }
    if (fd < 0) {
        runtime_fault(FAULT_IO, "StandardInput is closed");
        return;
    }
    int32_t off = 0;
    while (off < text->bytes) {
        ssize_t n = write(fd, text->data + off, (size_t)(text->bytes - off));
        if (n < 0) {
            if (errno == EINTR) continue;
            runtime_fault(FAULT_IO, "failed writing to child StandardInput");
            return;
        }
        off += (int32_t)n;
    }
#endif
}

void csxx_proc_close_stdin(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PROCS) return;
#ifdef _WIN32
    HANDLE hw = INVALID_HANDLE_VALUE;
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    if (slot && slot->used) {
        hw = slot->stdin_w;
        slot->stdin_w = INVALID_HANDLE_VALUE;
    }
    csxx_os_unlock();
    if (hw != INVALID_HANDLE_VALUE) CloseHandle(hw);
#else
    int fd = -1;
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    if (slot && slot->used) {
        fd = slot->stdin_w;
        slot->stdin_w = -1;
    }
    csxx_os_unlock();
    if (fd >= 0) close(fd);
#endif
}

static int csxx_proc_raw_read_chunk(int64_t h, int32_t is_err, char *dst, int32_t max_len) {
    if (max_len <= 0) return 0;
#ifdef _WIN32
    csxx_os_lock();
    CsxxProcSlot *slot = (h > 0 && h < CSXX_MAX_PROCS) ? csxx_procs[h] : NULL;
    if (!slot || !slot->used) {
        csxx_os_unlock();
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return -1;
    }
    int flag = is_err ? 4 : 2;
    if (!(slot->redir_flags & flag)) {
        csxx_os_unlock();
        runtime_fault(FAULT_ARGUMENT, is_err ? "StandardError is not redirected" : "StandardOutput is not redirected");
        return -1;
    }
    HANDLE hr = is_err ? slot->stderr_r : slot->stdout_r;
    csxx_os_unlock();
    if (hr == INVALID_HANDLE_VALUE) return 0;
    DWORD got = 0;
    if (!ReadFile(hr, dst, (DWORD)max_len, &got, NULL)) {
        DWORD err = GetLastError();
        if (err == ERROR_BROKEN_PIPE || err == ERROR_HANDLE_EOF) return 0;
        runtime_fault(FAULT_IO, "failed reading child process output");
        return -1;
    }
    return (int)got;
#else
    csxx_os_lock();
    CsxxProcSlot *slot = (h > 0 && h < CSXX_MAX_PROCS) ? csxx_procs[h] : NULL;
    if (!slot || !slot->used) {
        csxx_os_unlock();
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return -1;
    }
    int flag = is_err ? 4 : 2;
    if (!(slot->redir_flags & flag)) {
        csxx_os_unlock();
        runtime_fault(FAULT_ARGUMENT, is_err ? "StandardError is not redirected" : "StandardOutput is not redirected");
        return -1;
    }
    int fd = is_err ? slot->stderr_r : slot->stdout_r;
    csxx_os_unlock();
    if (fd < 0) return 0;
    ssize_t n;
    do {
        n = read(fd, dst, (size_t)max_len);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        runtime_fault(FAULT_IO, "failed reading child process output");
        return -1;
    }
    return (int)n;
#endif
}

int32_t csxx_proc_read_arr(int64_t h, int32_t is_err, void *arr_obj, int32_t offset, int32_t count) {
    Array *arr = (Array *)arr_obj;
    if (!arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null process read buffer");
        return 0;
    }
    if (count == 0) return 0;
    char *dst = (char *)array_storage(arr)->data + offset;

    csxx_os_lock();
    CsxxProcSlot *slot = (h > 0 && h < CSXX_MAX_PROCS) ? csxx_procs[h] : NULL;
    if (slot && slot->used) {
        CsxxStreamBuf *sb = is_err ? &slot->err_buf : &slot->out_buf;
        if (sb->pos < sb->len) {
            size_t avail = sb->len - sb->pos;
            size_t take = avail < (size_t)count ? avail : (size_t)count;
            memcpy(dst, sb->buf + sb->pos, take);
            sb->pos += take;
            if (sb->pos == sb->len) {
                sb->pos = 0;
                sb->len = 0;
            }
            csxx_os_unlock();
            return (int32_t)take;
        }
    }
    csxx_os_unlock();

    int n = csxx_proc_raw_read_chunk(h, is_err, dst, count);
    return n < 0 ? 0 : (int32_t)n;
}

void *csxx_proc_read_line(int64_t h, int32_t is_err) {
    if (h <= 0 || h >= CSXX_MAX_PROCS) {
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return NULL;
    }
    char chunk[1024];
    for (;;) {
        csxx_os_lock();
        CsxxProcSlot *slot = csxx_procs[h];
        if (!slot || !slot->used) {
            csxx_os_unlock();
            runtime_fault(FAULT_DISPOSED, "Process is disposed");
            return NULL;
        }
        CsxxStreamBuf *sb = is_err ? &slot->err_buf : &slot->out_buf;
        for (size_t i = sb->pos; i < sb->len; ++i) {
            if (sb->buf[i] == '\n') {
                size_t line_end = i;
                if (line_end > sb->pos && sb->buf[line_end - 1] == '\r') line_end--;
                size_t line_len = line_end - sb->pos;
                char *tmp = malloc(line_len + 1);
                if (!tmp) FAIL("out of memory");
                if (line_len > 0) memcpy(tmp, sb->buf + sb->pos, line_len);
                tmp[line_len] = '\0';
                sb->pos = i + 1;
                if (sb->pos == sb->len) {
                    sb->pos = 0;
                    sb->len = 0;
                }
                csxx_os_unlock();
                Text *res = decode_utf8(tmp, (int64_t)line_len, 0);
                if (!res) res = csxx_string(tmp, (int64_t)line_len);
                free(tmp);
                return res;
            }
        }
        if (sb->eof) {
            if (sb->pos < sb->len) {
                size_t rem = sb->len - sb->pos;
                if (rem > 0 && sb->buf[sb->pos + rem - 1] == '\r') rem--;
                char *tmp = malloc(rem + 1);
                if (!tmp) FAIL("out of memory");
                if (rem > 0) memcpy(tmp, sb->buf + sb->pos, rem);
                tmp[rem] = '\0';
                sb->pos = 0;
                sb->len = 0;
                csxx_os_unlock();
                Text *res = decode_utf8(tmp, (int64_t)rem, 0);
                if (!res) res = csxx_string(tmp, (int64_t)rem);
                free(tmp);
                return res;
            }
            csxx_os_unlock();
            return NULL;
        }
        csxx_os_unlock();

        int got = csxx_proc_raw_read_chunk(h, is_err, chunk, (int32_t)sizeof(chunk));
        if (got < 0) return NULL;
        csxx_os_lock();
        slot = csxx_procs[h];
        if (!slot || !slot->used) {
            csxx_os_unlock();
            return NULL;
        }
        sb = is_err ? &slot->err_buf : &slot->out_buf;
        if (got == 0) {
            sb->eof = 1;
        } else {
            if (sb->pos > 0 && sb->len + (size_t)got > sb->cap) {
                size_t rem = sb->len - sb->pos;
                if (rem > 0) memmove(sb->buf, sb->buf + sb->pos, rem);
                sb->pos = 0;
                sb->len = rem;
            }
            if (sb->len + (size_t)got > sb->cap) {
                size_t ncap = sb->cap ? sb->cap * 2 : 2048;
                while (ncap < sb->len + (size_t)got) ncap *= 2;
                char *nb = realloc(sb->buf, ncap);
                if (!nb) FAIL("out of memory");
                sb->buf = nb;
                sb->cap = ncap;
            }
            memcpy(sb->buf + sb->len, chunk, (size_t)got);
            sb->len += (size_t)got;
        }
        csxx_os_unlock();
    }
}

void *csxx_proc_read_to_end(int64_t h, int32_t is_err) {
    if (h <= 0 || h >= CSXX_MAX_PROCS) {
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return NULL;
    }
    Buffer acc = {0};
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    if (slot && slot->used) {
        CsxxStreamBuf *sb = is_err ? &slot->err_buf : &slot->out_buf;
        if (sb->pos < sb->len) {
            append_bytes(&acc, sb->buf + sb->pos, sb->len - sb->pos);
            sb->pos = 0;
            sb->len = 0;
        }
    }
    csxx_os_unlock();

    char chunk[4096];
    for (;;) {
        int got = csxx_proc_raw_read_chunk(h, is_err, chunk, (int32_t)sizeof(chunk));
        if (got <= 0) break;
        append_bytes(&acc, chunk, (size_t)got);
    }
    Text *res = decode_utf8(acc.data ? acc.data : "", (int64_t)acc.size, 0);
    if (!res) res = csxx_string(acc.data ? acc.data : "", (int64_t)acc.size);
    free(acc.data);
    return res;
}

// Returns 1 if process has exited (setting *out_code), 0 if still running.
// timeout_ms == 0: non-blocking check; timeout_ms < 0: infinite wait; timeout_ms > 0: timed wait.
int32_t csxx_proc_wait(int64_t h, int32_t timeout_ms, int32_t *out_code) {
    *out_code = 0;
    if (h <= 0 || h >= CSXX_MAX_PROCS) {
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return 0;
    }
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    if (!slot || !slot->used) {
        csxx_os_unlock();
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return 0;
    }
    if (slot->exited) {
        *out_code = slot->exit_code;
        csxx_os_unlock();
        return 1;
    }
#ifdef _WIN32
    HANDLE hp = slot->hProcess;
    csxx_os_unlock();
    if (!hp) return 1;
    DWORD wait_arg = timeout_ms < 0 ? INFINITE : (DWORD)timeout_ms;
    DWORD wr = WaitForSingleObject(hp, wait_arg);
    if (wr != WAIT_OBJECT_0) return 0;
    DWORD code = 0;
    GetExitCodeProcess(hp, &code);
    csxx_os_lock();
    if (csxx_procs[h] && csxx_procs[h]->used) {
        csxx_procs[h]->exited = 1;
        csxx_procs[h]->exit_code = (int32_t)code;
    }
    csxx_os_unlock();
    *out_code = (int32_t)code;
    return 1;
#else
    pid_t pid = (pid_t)slot->pid;
    csxx_os_unlock();

    int64_t start_ns = csxx_timestamp();
    for (;;) {
        int status = 0;
        int opts = (timeout_ms < 0) ? 0 : WNOHANG;
        pid_t r;
        do {
            r = waitpid(pid, &status, opts);
        } while (r < 0 && errno == EINTR);

        if (r == pid) {
            int32_t code = WIFEXITED(status)
                ? (int32_t)WEXITSTATUS(status)
                : (WIFSIGNALED(status) ? (128 + (int32_t)WTERMSIG(status)) : -1);
            csxx_os_lock();
            if (csxx_procs[h] && csxx_procs[h]->used) {
                csxx_procs[h]->exited = 1;
                csxx_procs[h]->exit_code = code;
            }
            csxx_os_unlock();
            *out_code = code;
            return 1;
        }
        if (r < 0 && errno == ECHILD) {
            csxx_os_lock();
            if (csxx_procs[h] && csxx_procs[h]->used) {
                *out_code = csxx_procs[h]->exit_code;
                csxx_procs[h]->exited = 1;
            }
            csxx_os_unlock();
            return 1;
        }
        if (timeout_ms == 0) return 0;
        int64_t elapsed_ms = (csxx_timestamp() - start_ns) / INT64_C(1000000);
        if (elapsed_ms >= (int64_t)timeout_ms) return 0;
        int64_t rem = (int64_t)timeout_ms - elapsed_ms;
        csxx_os_sleep_ms(rem > 4 ? 4 : (int32_t)rem);
    }
#endif
}

void csxx_proc_kill(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PROCS) {
        runtime_fault(FAULT_DISPOSED, "Process is disposed");
        return;
    }
#ifdef _WIN32
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    HANDLE hp = (slot && slot->used && !slot->exited) ? slot->hProcess : NULL;
    csxx_os_unlock();
    if (hp) (void)TerminateProcess(hp, 137);
#else
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    pid_t pid = (slot && slot->used && !slot->exited) ? (pid_t)slot->pid : -1;
    csxx_os_unlock();
    if (pid > 0) (void)kill(pid, SIGKILL);
#endif
}

void csxx_proc_kill_pid(int32_t pid) {
    if (pid <= 0) {
        runtime_fault(FAULT_RANGE, "invalid process id");
        return;
    }
#ifdef _WIN32
    HANDLE hp = OpenProcess(PROCESS_TERMINATE, FALSE, (DWORD)pid);
    if (!hp) {
        runtime_fault(FAULT_IO, "cannot open process for termination");
        return;
    }
    BOOL ok = TerminateProcess(hp, 137);
    CloseHandle(hp);
    if (!ok) runtime_fault(FAULT_IO, "TerminateProcess failed");
#else
    if (kill((pid_t)pid, SIGKILL) != 0 && errno != ESRCH) {
        runtime_fault(errno == EPERM ? FAULT_ACCESS : FAULT_IO, "kill failed");
    }
#endif
}

void csxx_proc_close(int64_t h) {
    if (h <= 0 || h >= CSXX_MAX_PROCS) return;
#ifdef _WIN32
    HANDLE hp = NULL, iw = INVALID_HANDLE_VALUE, or_h = INVALID_HANDLE_VALUE, er_h = INVALID_HANDLE_VALUE;
    char *b1 = NULL, *b2 = NULL;
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    if (slot && slot->used) {
        hp = slot->hProcess;
        iw = slot->stdin_w;
        or_h = slot->stdout_r;
        er_h = slot->stderr_r;
        b1 = slot->out_buf.buf;
        b2 = slot->err_buf.buf;
        memset(slot, 0, sizeof(*slot));
    }
    csxx_os_unlock();
    if (iw != INVALID_HANDLE_VALUE) CloseHandle(iw);
    if (or_h != INVALID_HANDLE_VALUE) CloseHandle(or_h);
    if (er_h != INVALID_HANDLE_VALUE) CloseHandle(er_h);
    if (hp) CloseHandle(hp);
    free(b1);
    free(b2);
#else
    int iw = -1, or_fd = -1, er_fd = -1;
    char *b1 = NULL, *b2 = NULL;
    csxx_os_lock();
    CsxxProcSlot *slot = csxx_procs[h];
    if (slot && slot->used) {
        iw = slot->stdin_w;
        or_fd = slot->stdout_r;
        er_fd = slot->stderr_r;
        b1 = slot->out_buf.buf;
        b2 = slot->err_buf.buf;
        memset(slot, 0, sizeof(*slot));
    }
    csxx_os_unlock();
    if (iw >= 0) close(iw);
    if (or_fd >= 0) close(or_fd);
    if (er_fd >= 0) close(er_fd);
    free(b1);
    free(b2);
#endif
}

// ============================================================================
// 4. MemoryMappedFile, Extended OS File Ops, and Win32 Registry
// ============================================================================

#define CSXX_MAX_MMF 2048
#define CSXX_MAX_MMF_VIEWS 4096

typedef struct {
    int used;
    int64_t capacity;
    int32_t access; // 0=ReadWrite, 1=Read, 2=CopyOnWrite
    int is_anon;
#ifdef _WIN32
    HANDLE hFile;
    HANDLE hMapping;
#else
    int fd;
#endif
} CsxxMmfSlot;

typedef struct {
    int used;
    void *raw_map_base;
    size_t raw_map_len;
    unsigned char *user_ptr;
    int64_t user_size;
    int64_t nbuf_handle;
    int64_t nbuf_gen;
} CsxxMmfViewSlot;

static CsxxMmfSlot *csxx_mmfs[CSXX_MAX_MMF];
static CsxxMmfViewSlot *csxx_mmf_views[CSXX_MAX_MMF_VIEWS];

static int64_t csxx_mmf_alloc(CsxxMmfSlot **out_slot) {
    csxx_os_lock();
    for (int32_t i = 1; i < CSXX_MAX_MMF; ++i) {
        if (!csxx_mmfs[i] || !csxx_mmfs[i]->used) {
            if (!csxx_mmfs[i]) {
                csxx_mmfs[i] = calloc(1, sizeof(CsxxMmfSlot));
                if (!csxx_mmfs[i]) {
                    csxx_os_unlock();
                    FAIL("out of memory");
                    return 0;
                }
            }
            memset(csxx_mmfs[i], 0, sizeof(CsxxMmfSlot));
            csxx_mmfs[i]->used = 1;
#ifdef _WIN32
            csxx_mmfs[i]->hFile = INVALID_HANDLE_VALUE;
            csxx_mmfs[i]->hMapping = NULL;
#else
            csxx_mmfs[i]->fd = -1;
#endif
            *out_slot = csxx_mmfs[i];
            csxx_os_unlock();
            return (int64_t)i;
        }
    }
    csxx_os_unlock();
    FAIL("MemoryMappedFile table capacity exceeded");
    return 0;
}

static int64_t csxx_mmf_view_alloc(CsxxMmfViewSlot **out_slot) {
    csxx_os_lock();
    for (int32_t i = 1; i < CSXX_MAX_MMF_VIEWS; ++i) {
        if (!csxx_mmf_views[i] || !csxx_mmf_views[i]->used) {
            if (!csxx_mmf_views[i]) {
                csxx_mmf_views[i] = calloc(1, sizeof(CsxxMmfViewSlot));
                if (!csxx_mmf_views[i]) {
                    csxx_os_unlock();
                    FAIL("out of memory");
                    return 0;
                }
            }
            memset(csxx_mmf_views[i], 0, sizeof(CsxxMmfViewSlot));
            csxx_mmf_views[i]->used = 1;
            *out_slot = csxx_mmf_views[i];
            csxx_os_unlock();
            return (int64_t)i;
        }
    }
    csxx_os_unlock();
    FAIL("MemoryMappedViewAccessor table capacity exceeded");
    return 0;
}

int64_t csxx_mmf_create_from_file(void *path_obj, int64_t capacity, int32_t access) {
    const Text *path = (const Text *)path_obj;
    if (!path || !path->bytes || memchr(path->data, '\0', (size_t)path->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid MemoryMappedFile path");
        return 0;
    }
    if (capacity < 0) {
        runtime_fault(FAULT_RANGE, "negative MemoryMappedFile capacity");
        return 0;
    }
#ifdef _WIN32
    wchar_t *wpath = to_wide(path);
    DWORD f_access = (access == 1) ? GENERIC_READ : (GENERIC_READ | GENERIC_WRITE);
    DWORD disp = (access == 1) ? OPEN_EXISTING : OPEN_ALWAYS;
    HANDLE hf = CreateFileW(wpath, f_access, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, disp, FILE_ATTRIBUTE_NORMAL, NULL);
    free(wpath);
    if (hf == INVALID_HANDLE_VALUE) {
        DWORD err = GetLastError();
        runtime_fault(err == ERROR_FILE_NOT_FOUND ? FAULT_NOT_FOUND : FAULT_IO, "cannot open file for memory mapping");
        return 0;
    }
    LARGE_INTEGER fsize;
    if (!GetFileSizeEx(hf, &fsize)) {
        CloseHandle(hf);
        runtime_fault(FAULT_IO, "cannot query file size for memory mapping");
        return 0;
    }
    int64_t eff_cap = capacity > 0 ? capacity : (int64_t)fsize.QuadPart;
    if (eff_cap <= 0) {
        CloseHandle(hf);
        runtime_fault(FAULT_ARGUMENT, "cannot map a zero-length file without specifying positive capacity");
        return 0;
    }
    DWORD protect = (access == 1) ? PAGE_READONLY : (access == 2 ? PAGE_WRITECOPY : PAGE_READWRITE);
    DWORD hi = (DWORD)((uint64_t)eff_cap >> 32);
    DWORD lo = (DWORD)((uint64_t)eff_cap & 0xFFFFFFFFu);
    HANDLE hm = CreateFileMappingW(hf, NULL, protect, hi, lo, NULL);
    if (!hm) {
        CloseHandle(hf);
        runtime_fault(FAULT_IO, "CreateFileMappingW failed");
        return 0;
    }
    CsxxMmfSlot *slot = NULL;
    int64_t id = csxx_mmf_alloc(&slot);
    slot->hFile = hf;
    slot->hMapping = hm;
    slot->capacity = eff_cap;
    slot->access = access;
    return id;
#else
    int oflags = (access == 1) ? O_RDONLY : (O_RDWR | O_CREAT);
    int fd = open(path->data, oflags, 0666);
    if (fd < 0) {
        runtime_fault(errno == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "cannot open file for memory mapping");
        return 0;
    }
    struct stat st;
    if (fstat(fd, &st) != 0) {
        close(fd);
        runtime_fault(FAULT_IO, "cannot stat file for memory mapping");
        return 0;
    }
    int64_t cur_size = (int64_t)st.st_size;
    int64_t eff_cap = capacity > 0 ? capacity : cur_size;
    if (eff_cap <= 0) {
        close(fd);
        runtime_fault(FAULT_ARGUMENT, "cannot map a zero-length file without specifying positive capacity");
        return 0;
    }
    if (access != 1 && eff_cap > cur_size) {
        if (ftruncate(fd, (off_t)eff_cap) != 0) {
            close(fd);
            runtime_fault(FAULT_IO, "cannot extend file for memory mapping");
            return 0;
        }
    }
    CsxxMmfSlot *slot = NULL;
    int64_t id = csxx_mmf_alloc(&slot);
    slot->fd = fd;
    slot->capacity = eff_cap;
    slot->access = access;
    return id;
#endif
}

int64_t csxx_mmf_create_named(void *name_obj, int64_t capacity, int32_t open_existing_allowed) {
    const Text *name = (const Text *)name_obj;
    if (capacity <= 0) {
        runtime_fault(FAULT_RANGE, "MemoryMappedFile capacity must be positive");
        return 0;
    }
#ifdef _WIN32
    wchar_t *wname = (name && name->bytes > 0) ? to_wide(name) : NULL;
    DWORD hi = (DWORD)((uint64_t)capacity >> 32);
    DWORD lo = (DWORD)((uint64_t)capacity & 0xFFFFFFFFu);
    HANDLE hm = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, hi, lo, wname);
    DWORD err = GetLastError();
    free(wname);
    if (!hm) {
        runtime_fault(FAULT_IO, "CreateFileMappingW failed");
        return 0;
    }
    if (!open_existing_allowed && err == ERROR_ALREADY_EXISTS) {
        CloseHandle(hm);
        runtime_fault(FAULT_IO, "named memory mapping already exists");
        return 0;
    }
    CsxxMmfSlot *slot = NULL;
    int64_t id = csxx_mmf_alloc(&slot);
    slot->hFile = INVALID_HANDLE_VALUE;
    slot->hMapping = hm;
    slot->capacity = capacity;
    slot->access = 0;
    slot->is_anon = (name == NULL || name->bytes == 0);
    return id;
#else
    if (!name || name->bytes == 0) {
        CsxxMmfSlot *slot = NULL;
        int64_t id = csxx_mmf_alloc(&slot);
        slot->fd = -1;
        slot->capacity = capacity;
        slot->access = 0;
        slot->is_anon = 1;
        return id;
    }
    if (memchr(name->data, '\0', (size_t)name->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid mapName");
        return 0;
    }
    char path[256];
    Buffer clean = {0};
    for (int32_t i = 0; i < name->bytes; ++i) {
        char c = name->data[i];
        char out_c = (c == '/' || c == '\\') ? '_' : c;
        append_bytes(&clean, &out_c, 1);
    }
    char zero = '\0';
    append_bytes(&clean, &zero, 1);
    int n = snprintf(path, sizeof path, "/tmp/csxx_mmf_%s", clean.data ? clean.data : "anon");
    free(clean.data);
    if (n <= 0 || (size_t)n >= sizeof path) {
        runtime_fault(FAULT_ARGUMENT, "mapName too long");
        return 0;
    }
    int flags = O_RDWR | O_CREAT;
    if (!open_existing_allowed) {
        // For CreateNew on POSIX, reset or create fresh backing file.
        flags |= O_TRUNC;
    }
    int fd = open(path, flags, 0600);
    if (fd < 0) {
        runtime_fault(FAULT_IO, "cannot open shared memory backing file");
        return 0;
    }
    struct stat st;
    if (fstat(fd, &st) == 0 && (int64_t)st.st_size < capacity) {
        if (ftruncate(fd, (off_t)capacity) != 0) {
            close(fd);
            runtime_fault(FAULT_IO, "cannot size shared memory backing file");
            return 0;
        }
    }
    CsxxMmfSlot *slot = NULL;
    int64_t id = csxx_mmf_alloc(&slot);
    slot->fd = fd;
    slot->capacity = capacity;
    slot->access = 0;
    slot->is_anon = 0;
    return id;
#endif
}

int64_t csxx_mmf_map_view(
    int64_t mmf_h,
    int64_t offset,
    int64_t size,
    int32_t access,
    int64_t *out_actual_size,
    int64_t *out_nbuf_h,
    int64_t *out_nbuf_gen)
{
    *out_actual_size = 0;
    *out_nbuf_h = 0;
    *out_nbuf_gen = 0;
    if (offset < 0 || size < 0) {
        runtime_fault(FAULT_RANGE, "negative MemoryMappedFile view offset or size");
        return 0;
    }
    csxx_os_lock();
    CsxxMmfSlot *mmf = (mmf_h > 0 && mmf_h < CSXX_MAX_MMF) ? csxx_mmfs[mmf_h] : NULL;
    if (!mmf || !mmf->used) {
        csxx_os_unlock();
        runtime_fault(FAULT_DISPOSED, "MemoryMappedFile is disposed");
        return 0;
    }
    int64_t cap = mmf->capacity;
    int32_t eff_access = access < 0 ? mmf->access : access;
    int is_anon = mmf->is_anon;
#ifdef _WIN32
    HANDLE hMap = mmf->hMapping;
#else
    int fd = mmf->fd;
#endif
    csxx_os_unlock();

    if (offset > cap) {
        runtime_fault(FAULT_RANGE, "MemoryMappedFile view offset exceeds capacity");
        return 0;
    }
    int64_t actual = size == 0 ? (cap - offset) : size;
    if (actual <= 0 || offset + actual > cap) {
        runtime_fault(FAULT_RANGE, "MemoryMappedFile view range exceeds capacity");
        return 0;
    }

#ifdef _WIN32
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    int64_t gran = si.dwAllocationGranularity > 0 ? (int64_t)si.dwAllocationGranularity : 65536;
    int64_t aligned_off = is_anon ? 0 : (offset / gran) * gran;
    int64_t delta = offset - aligned_off;
    size_t map_len = (size_t)(actual + delta);
    DWORD desired = eff_access == 1 ? FILE_MAP_READ : (eff_access == 2 ? FILE_MAP_COPY : FILE_MAP_ALL_ACCESS);
    DWORD off_hi = (DWORD)((uint64_t)aligned_off >> 32);
    DWORD off_lo = (DWORD)((uint64_t)aligned_off & 0xFFFFFFFFu);
    void *base = MapViewOfFile(hMap, desired, off_hi, off_lo, map_len);
    if (!base) {
        runtime_fault(FAULT_IO, "MapViewOfFile failed");
        return 0;
    }
#else
    long pg = sysconf(_SC_PAGESIZE);
    int64_t gran = pg > 0 ? (int64_t)pg : 4096;
    int64_t aligned_off = is_anon ? 0 : (offset / gran) * gran;
    int64_t delta = offset - aligned_off;
    size_t map_len = (size_t)(actual + delta);
    int prot = eff_access == 1 ? PROT_READ : (PROT_READ | PROT_WRITE);
    int flags = (eff_access == 2 || is_anon) ? MAP_PRIVATE : MAP_SHARED;
#ifdef MAP_ANON
    if (is_anon) flags |= MAP_ANON;
#elif defined(MAP_ANONYMOUS)
    if (is_anon) flags |= MAP_ANONYMOUS;
#endif
    void *base = mmap(NULL, map_len, prot, flags, is_anon ? -1 : fd, (off_t)aligned_off);
    if (base == MAP_FAILED) {
        runtime_fault(FAULT_IO, "mmap failed");
        return 0;
    }
#endif

    unsigned char *uptr = (unsigned char *)base + delta;
    int32_t span_len = actual > (int64_t)INT32_MAX ? INT32_MAX : (int32_t)actual;
    int64_t nbuf_gen = 0;
    int64_t nbuf_h = csxx_native_buf_adopt_external(uptr, span_len, &nbuf_gen);

    CsxxMmfViewSlot *vslot = NULL;
    int64_t vid = csxx_mmf_view_alloc(&vslot);
    vslot->raw_map_base = base;
    vslot->raw_map_len = map_len;
    vslot->user_ptr = uptr;
    vslot->user_size = actual;
    vslot->nbuf_handle = nbuf_h;
    vslot->nbuf_gen = nbuf_gen;

    *out_actual_size = actual;
    *out_nbuf_h = nbuf_h;
    *out_nbuf_gen = nbuf_gen;
    return vid;
}

void *csxx_mmf_view_ptr(int64_t view_h) {
    csxx_os_lock();
    CsxxMmfViewSlot *v = (view_h > 0 && view_h < CSXX_MAX_MMF_VIEWS) ? csxx_mmf_views[view_h] : NULL;
    void *p = (v && v->used) ? v->user_ptr : NULL;
    csxx_os_unlock();
    if (!p) runtime_fault(FAULT_DISPOSED, "MemoryMappedViewAccessor is disposed");
    return p;
}

void csxx_mmf_view_flush(int64_t view_h) {
    csxx_os_lock();
    CsxxMmfViewSlot *v = (view_h > 0 && view_h < CSXX_MAX_MMF_VIEWS) ? csxx_mmf_views[view_h] : NULL;
    void *base = (v && v->used) ? v->raw_map_base : NULL;
    size_t len = (v && v->used) ? v->raw_map_len : 0;
    csxx_os_unlock();
    if (!base) {
        runtime_fault(FAULT_DISPOSED, "MemoryMappedViewAccessor is disposed");
        return;
    }
#ifdef _WIN32
    (void)FlushViewOfFile(base, len);
#else
    (void)msync(base, len, MS_SYNC);
#endif
}

void csxx_mmf_view_close(int64_t view_h) {
    if (view_h <= 0 || view_h >= CSXX_MAX_MMF_VIEWS) return;
    void *base = NULL;
    size_t len = 0;
    int64_t nh = 0, ng = 0;
    csxx_os_lock();
    CsxxMmfViewSlot *v = csxx_mmf_views[view_h];
    if (v && v->used) {
        base = v->raw_map_base;
        len = v->raw_map_len;
        nh = v->nbuf_handle;
        ng = v->nbuf_gen;
        memset(v, 0, sizeof(*v));
    }
    csxx_os_unlock();
    if (nh != 0) csxx_native_buf_dispose(nh, ng);
    if (base) {
#ifdef _WIN32
        (void)UnmapViewOfFile(base);
#else
        (void)munmap(base, len);
#endif
    }
}

void csxx_mmf_close(int64_t mmf_h) {
    if (mmf_h <= 0 || mmf_h >= CSXX_MAX_MMF) return;
#ifdef _WIN32
    HANDLE hf = INVALID_HANDLE_VALUE, hm = NULL;
    csxx_os_lock();
    CsxxMmfSlot *m = csxx_mmfs[mmf_h];
    if (m && m->used) {
        hf = m->hFile;
        hm = m->hMapping;
        memset(m, 0, sizeof(*m));
    }
    csxx_os_unlock();
    if (hm) CloseHandle(hm);
    if (hf != INVALID_HANDLE_VALUE) CloseHandle(hf);
#else
    int fd = -1;
    csxx_os_lock();
    CsxxMmfSlot *m = csxx_mmfs[mmf_h];
    if (m && m->used) {
        fd = m->fd;
        memset(m, 0, sizeof(*m));
    }
    csxx_os_unlock();
    if (fd >= 0) close(fd);
#endif
}

// Extended OS file metadata, permissions, symlinks, and hardlinks.
int32_t csxx_fs_stat(void *path_obj, int64_t *out_size, int64_t *out_mtime_ticks, int32_t *out_mode) {
    *out_size = 0;
    *out_mtime_ticks = 0;
    *out_mode = 0;
    const Text *path = (const Text *)path_obj;
    if (!path || !path->bytes || memchr(path->data, '\0', (size_t)path->bytes)) return 0;
#ifdef _WIN32
    wchar_t *wpath = to_wide(path);
    WIN32_FILE_ATTRIBUTE_DATA fad;
    BOOL ok = GetFileAttributesExW(wpath, GetFileExInfoStandard, &fad);
    free(wpath);
    if (!ok || (fad.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) return 0;
    uint64_t sz = ((uint64_t)fad.nFileSizeHigh << 32) | (uint64_t)fad.nFileSizeLow;
    uint64_t ft = ((uint64_t)fad.ftLastWriteTime.dwHighDateTime << 32) | (uint64_t)fad.ftLastWriteTime.dwLowDateTime;
    *out_size = (int64_t)sz;
    // Windows FILETIME epoch (1601-01-01) to .NET DateTime ticks (0001-01-01).
    *out_mtime_ticks = (int64_t)ft + INT64_C(504911232000000000);
    *out_mode = (fad.dwFileAttributes & FILE_ATTRIBUTE_READONLY) ? 0444 : 0666;
    return 1;
#else
    struct stat st;
    if (stat(path->data, &st) != 0) return 0;
    // A directory has Unix permissions, but is not a regular FileInfo.
    if (S_ISDIR(st.st_mode)) {
        *out_mode = (int32_t)(st.st_mode & 07777);
        return 2;
    }
    *out_size = (int64_t)st.st_size;
#ifdef __APPLE__
    int64_t sec = (int64_t)st.st_mtimespec.tv_sec;
    int64_t nsec = (int64_t)st.st_mtimespec.tv_nsec;
#else
    int64_t sec = (int64_t)st.st_mtim.tv_sec;
    int64_t nsec = (int64_t)st.st_mtim.tv_nsec;
#endif
    *out_mtime_ticks = sec * INT64_C(10000000) + (nsec / 100) + INT64_C(621355968000000000);
    *out_mode = (int32_t)(st.st_mode & 07777);
    return 1;
#endif
}

void csxx_fs_chmod(void *path_obj, int32_t mode) {
    const Text *path = (const Text *)path_obj;
    if (!path || !path->bytes || memchr(path->data, '\0', (size_t)path->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid path");
        return;
    }
#ifdef _WIN32
    wchar_t *wpath = to_wide(path);
    DWORD attrs = GetFileAttributesW(wpath);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        free(wpath);
        runtime_fault(FAULT_NOT_FOUND, "file not found");
        return;
    }
    if ((mode & 0222) == 0) attrs |= FILE_ATTRIBUTE_READONLY;
    else attrs &= ~FILE_ATTRIBUTE_READONLY;
    BOOL ok = SetFileAttributesW(wpath, attrs);
    free(wpath);
    if (!ok) runtime_fault(FAULT_IO, "SetFileAttributesW failed");
#else
    if (chmod(path->data, (mode_t)(mode & 07777)) != 0) {
        runtime_fault(errno == ENOENT ? FAULT_NOT_FOUND : (errno == EPERM || errno == EACCES ? FAULT_ACCESS : FAULT_IO), "chmod failed");
    }
#endif
}

void csxx_fs_symlink(void *link_obj, void *target_obj, int32_t is_dir) {
    const Text *link_path = (const Text *)link_obj;
    const Text *target_path = (const Text *)target_obj;
    if (!link_path || !target_path) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null symbolic link path");
        return;
    }
    if (!link_path->bytes || !target_path->bytes ||
        memchr(link_path->data, '\0', (size_t)link_path->bytes) ||
        memchr(target_path->data, '\0', (size_t)target_path->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid symbolic link path");
        return;
    }
#ifdef _WIN32
    wchar_t *wlink = to_wide(link_path);
    wchar_t *wtarget = to_wide(target_path);
    DWORD flags = 0x2; // SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
    if (is_dir) flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
    BOOLEAN ok = CreateSymbolicLinkW(wlink, wtarget, flags);
    if (!ok) {
        // Retry without ALLOW_UNPRIVILEGED_CREATE on older Windows builds.
        ok = CreateSymbolicLinkW(wlink, wtarget, is_dir ? SYMBOLIC_LINK_FLAG_DIRECTORY : 0);
    }
    DWORD err = GetLastError();
    free(wlink);
    free(wtarget);
    if (!ok) {
        runtime_fault(err == ERROR_PRIVILEGE_NOT_HELD || err == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "CreateSymbolicLinkW failed");
    }
#else
    (void)is_dir;
    if (symlink(target_path->data, link_path->data) != 0) {
        runtime_fault(errno == EACCES || errno == EPERM ? FAULT_ACCESS : FAULT_IO, "symlink failed");
    }
#endif
}

void *csxx_fs_readlink(void *link_obj) {
    const Text *link_path = (const Text *)link_obj;
    if (!link_path) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null path");
        return NULL;
    }
    if (!link_path->bytes || memchr(link_path->data, '\0', (size_t)link_path->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid path");
        return NULL;
    }
#ifdef _WIN32
    wchar_t *wlink = to_wide(link_path);
    DWORD attrs = GetFileAttributesW(wlink);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        free(wlink);
        runtime_fault(FAULT_NOT_FOUND, "link path not found");
        return NULL;
    }
    if (!(attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
        free(wlink);
        return NULL;
    }
    HANDLE h = CreateFileW(wlink, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    free(wlink);
    if (h == INVALID_HANDLE_VALUE) return NULL;
    wchar_t wbuf[4096];
    DWORD len = GetFinalPathNameByHandleW(h, wbuf, 4096, FILE_NAME_NORMALIZED);
    CloseHandle(h);
    if (len == 0 || len >= 4096) return NULL;
    const wchar_t *p = wbuf;
    if (len >= 4 && wcsncmp(wbuf, L"\\\\?\\", 4) == 0) {
        p += 4;
        len -= 4;
    }
    return from_wide(p, (int)len);
#else
    struct stat lst;
    if (lstat(link_path->data, &lst) != 0) {
        runtime_fault(errno == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "link path not found");
        return NULL;
    }
    if (!S_ISLNK(lst.st_mode)) return NULL;
    char buf[4096];
    ssize_t n = readlink(link_path->data, buf, sizeof(buf) - 1);
    if (n < 0) {
        runtime_fault(FAULT_IO, "readlink failed");
        return NULL;
    }
    buf[n] = '\0';
    Text *res = decode_utf8(buf, (int64_t)n, 0);
    return res ? res : csxx_string(buf, (int64_t)n);
#endif
}

void csxx_fs_hardlink(void *link_obj, void *existing_obj) {
    const Text *link_path = (const Text *)link_obj;
    const Text *existing_path = (const Text *)existing_obj;
    if (!link_path || !existing_path) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null hard link path");
        return;
    }
    if (!link_path->bytes || !existing_path->bytes ||
        memchr(link_path->data, '\0', (size_t)link_path->bytes) ||
        memchr(existing_path->data, '\0', (size_t)existing_path->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid hard link path");
        return;
    }
#ifdef _WIN32
    wchar_t *wlink = to_wide(link_path);
    wchar_t *wexist = to_wide(existing_path);
    BOOL ok = CreateHardLinkW(wlink, wexist, NULL);
    DWORD err = GetLastError();
    free(wlink);
    free(wexist);
    if (!ok) {
        runtime_fault(err == ERROR_FILE_NOT_FOUND ? FAULT_NOT_FOUND : FAULT_IO, "CreateHardLinkW failed");
    }
#else
    if (link(existing_path->data, link_path->data) != 0) {
        runtime_fault(errno == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "hard link failed");
    }
#endif
}

// Win32 Registry (Microsoft.Win32.Registry)
#ifdef _WIN32
static HKEY csxx_to_hkey(int64_t raw) {
    return (HKEY)(uintptr_t)(uint64_t)raw;
}
#endif

int64_t csxx_reg_open(int64_t base_hkey, void *subkey_obj, int32_t writable, int32_t create) {
#ifdef _WIN32
    const Text *sub = (const Text *)subkey_obj;
    if (!sub) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null registry subkey");
        return 0;
    }
    wchar_t *wsub = to_wide(sub);
    REGSAM sam = writable ? (KEY_READ | KEY_WRITE) : KEY_READ;
    HKEY out_key = NULL;
    LSTATUS st;
    if (create) {
        st = RegCreateKeyExW(csxx_to_hkey(base_hkey), wsub, 0, NULL, REG_OPTION_NON_VOLATILE, sam, NULL, &out_key, NULL);
    } else {
        st = RegOpenKeyExW(csxx_to_hkey(base_hkey), wsub, 0, sam, &out_key);
        if (st == ERROR_FILE_NOT_FOUND || st == ERROR_PATH_NOT_FOUND) {
            free(wsub);
            return 0;
        }
    }
    free(wsub);
    if (st != ERROR_SUCCESS) {
        runtime_fault(st == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "Windows Registry key operation failed");
        return 0;
    }
    return (int64_t)(uintptr_t)out_key;
#else
    (void)base_hkey; (void)subkey_obj; (void)writable; (void)create;
    return 0;
#endif
}

// out_kind: 0=missing, 1=String, 2=ExpandString, 3=Binary, 4=DWord, 11=QWord
int32_t csxx_reg_query_value(int64_t hkey, void *name_obj, void *out_str_arr, int64_t *out_num) {
    *out_num = 0;
#ifdef _WIN32
    const Text *name = (const Text *)name_obj;
    Array *sarr = (Array *)out_str_arr;
    wchar_t *wname = (name && name->bytes > 0) ? to_wide(name) : NULL;
    DWORD type = 0, cb = 0;
    LSTATUS st = RegQueryValueExW(csxx_to_hkey(hkey), wname, NULL, &type, NULL, &cb);
    if (st == ERROR_FILE_NOT_FOUND) {
        free(wname);
        return 0;
    }
    if (st != ERROR_SUCCESS) {
        free(wname);
        runtime_fault(st == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "RegQueryValueExW failed");
        return 0;
    }
    unsigned char *buf = malloc(cb + 4);
    if (!buf) FAIL("out of memory");
    memset(buf, 0, cb + 4);
    st = RegQueryValueExW(csxx_to_hkey(hkey), wname, NULL, &type, buf, &cb);
    free(wname);
    if (st != ERROR_SUCCESS) {
        free(buf);
        runtime_fault(FAULT_IO, "RegQueryValueExW failed");
        return 0;
    }
    if (type == REG_DWORD && cb >= 4) {
        uint32_t v = 0;
        memcpy(&v, buf, 4);
        *out_num = (int64_t)(int32_t)v;
        free(buf);
        return 4;
    }
    if (type == REG_QWORD && cb >= 8) {
        int64_t v = 0;
        memcpy(&v, buf, 8);
        *out_num = v;
        free(buf);
        return 11;
    }
    if (type == REG_SZ || type == REG_EXPAND_SZ) {
        const wchar_t *ws = (const wchar_t *)buf;
        size_t max_w = cb / sizeof(wchar_t);
        size_t wlen = 0;
        while (wlen < max_w && ws[wlen] != L'\0') wlen++;
        Text *t = from_wide(ws, (int)wlen);
        free(buf);
        if (sarr && sarr->length >= 1) {
            *(Text **)csxx_at(sarr, 0, sizeof(Text *)) = t ? t : csxx_string("", 0);
        }
        return type == REG_EXPAND_SZ ? 2 : 1;
    }
    free(buf);
    return type == REG_BINARY ? 3 : (int32_t)type;
#else
    (void)hkey; (void)name_obj; (void)out_str_arr;
    return 0;
#endif
}

void *csxx_reg_query_bytes(int64_t hkey, void *name_obj) {
#ifdef _WIN32
    const Text *name = (const Text *)name_obj;
    wchar_t *wname = (name && name->bytes > 0) ? to_wide(name) : NULL;
    DWORD type = 0, cb = 0;
    LSTATUS st = RegQueryValueExW(csxx_to_hkey(hkey), wname, NULL, &type, NULL, &cb);
    if (st == ERROR_FILE_NOT_FOUND || type != REG_BINARY) {
        free(wname);
        return NULL;
    }
    if (st != ERROR_SUCCESS) {
        free(wname);
        runtime_fault(st == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "RegQueryValueExW failed");
        return NULL;
    }
    unsigned char *buf = malloc(cb + 1);
    if (!buf) FAIL("out of memory");
    st = RegQueryValueExW(csxx_to_hkey(hkey), wname, NULL, &type, buf, &cb);
    free(wname);
    if (st != ERROR_SUCCESS) {
        free(buf);
        runtime_fault(FAULT_IO, "RegQueryValueExW failed");
        return NULL;
    }
    Array *raw = csxx_array((int32_t)cb, 1, NULL);
    if (cb > 0) memcpy(array_storage(raw)->data, buf, cb);
    free(buf);
    return raw;
#else
    (void)hkey; (void)name_obj;
    return NULL;
#endif
}

void csxx_reg_set_value(int64_t hkey, void *name_obj, int32_t kind, void *str_obj, int64_t num_val, void *bytes_obj) {
#ifdef _WIN32
    const Text *name = (const Text *)name_obj;
    const Text *str_val = (const Text *)str_obj;
    Array *bytes_val = (Array *)bytes_obj;
    wchar_t *wname = (name && name->bytes > 0) ? to_wide(name) : NULL;
    LSTATUS st = ERROR_INVALID_PARAMETER;
    if (kind == 1 || kind == 2) {
        wchar_t *wval = str_val ? to_wide(str_val) : NULL;
        const wchar_t *use = wval ? wval : L"";
        DWORD cb = (DWORD)((wcslen(use) + 1) * sizeof(wchar_t));
        st = RegSetValueExW(csxx_to_hkey(hkey), wname, 0, kind == 2 ? REG_EXPAND_SZ : REG_SZ, (const BYTE *)use, cb);
        free(wval);
    } else if (kind == 4) {
        DWORD v = (DWORD)(int32_t)num_val;
        st = RegSetValueExW(csxx_to_hkey(hkey), wname, 0, REG_DWORD, (const BYTE *)&v, sizeof v);
    } else if (kind == 11) {
        uint64_t v = (uint64_t)num_val;
        st = RegSetValueExW(csxx_to_hkey(hkey), wname, 0, REG_QWORD, (const BYTE *)&v, sizeof v);
    } else if (kind == 3 && bytes_val) {
        const BYTE *ptr = (const BYTE *)array_storage(bytes_val)->data;
        st = RegSetValueExW(csxx_to_hkey(hkey), wname, 0, REG_BINARY, ptr, (DWORD)bytes_val->length);
    }
    free(wname);
    if (st != ERROR_SUCCESS) {
        runtime_fault(st == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "RegSetValueExW failed");
    }
#else
    (void)hkey; (void)name_obj; (void)kind; (void)str_obj; (void)num_val; (void)bytes_obj;
#endif
}

int32_t csxx_reg_delete_value(int64_t hkey, void *name_obj) {
#ifdef _WIN32
    const Text *name = (const Text *)name_obj;
    wchar_t *wname = (name && name->bytes > 0) ? to_wide(name) : NULL;
    LSTATUS st = RegDeleteValueW(csxx_to_hkey(hkey), wname);
    free(wname);
    if (st == ERROR_FILE_NOT_FOUND) return 0;
    if (st != ERROR_SUCCESS) {
        runtime_fault(st == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "RegDeleteValueW failed");
        return 0;
    }
    return 1;
#else
    (void)hkey; (void)name_obj;
    return 0;
#endif
}

int32_t csxx_reg_delete_tree(int64_t hkey, void *subkey_obj) {
#ifdef _WIN32
    const Text *sub = (const Text *)subkey_obj;
    if (!sub) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null subkey");
        return 0;
    }
    wchar_t *wsub = to_wide(sub);
    LSTATUS st = RegDeleteTreeW(csxx_to_hkey(hkey), wsub);
    free(wsub);
    if (st == ERROR_FILE_NOT_FOUND || st == ERROR_PATH_NOT_FOUND) return 0;
    if (st != ERROR_SUCCESS) {
        runtime_fault(st == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "RegDeleteTreeW failed");
        return 0;
    }
    return 1;
#else
    (void)hkey; (void)subkey_obj;
    return 0;
#endif
}

void *csxx_reg_enum_names(int64_t hkey, int32_t enum_values) {
#ifdef _WIN32
    DWORD subkeys = 0, values = 0;
    if (RegQueryInfoKeyW(csxx_to_hkey(hkey), NULL, NULL, NULL, &subkeys, NULL, NULL, &values, NULL, NULL, NULL, NULL) != ERROR_SUCCESS) {
        return text_array(0);
    }
    DWORD cap = (enum_values ? values : subkeys) + 8;
    wchar_t **items = calloc(cap, sizeof(wchar_t *));
    if (!items) FAIL("out of memory");
    DWORD count = 0;
    wchar_t wbuf[16384];
    for (DWORD idx = 0; count < cap; ++idx) {
        DWORD cch = 16384;
        LSTATUS st = enum_values
            ? RegEnumValueW(csxx_to_hkey(hkey), idx, wbuf, &cch, NULL, NULL, NULL, NULL)
            : RegEnumKeyExW(csxx_to_hkey(hkey), idx, wbuf, &cch, NULL, NULL, NULL, NULL);
        if (st == ERROR_NO_MORE_ITEMS) break;
        if (st != ERROR_SUCCESS) continue;
        items[count] = malloc(((size_t)cch + 1) * sizeof(wchar_t));
        if (!items[count]) FAIL("out of memory");
        memcpy(items[count], wbuf, (size_t)cch * sizeof(wchar_t));
        items[count][cch] = L'\0';
        count++;
    }
    Array *arr = text_array((int32_t)count);
    for (DWORD i = 0; i < count; ++i) {
        *(Text **)csxx_at(arr, (int32_t)i, sizeof(Text *)) = from_wide(items[i], (int)wcslen(items[i]));
        free(items[i]);
    }
    free(items);
    return arr;
#else
    (void)hkey; (void)enum_values;
    return text_array(0);
#endif
}

void csxx_reg_close(int64_t hkey) {
#ifdef _WIN32
    if (hkey == 0) return;
    uint64_t u = (uint64_t)hkey;
    // Predefined root HKEYs (0x80000000..0x80000007) do not need RegCloseKey.
    if ((u & UINT64_C(0xFFFFFFFF80000000)) == UINT64_C(0xFFFFFFFF80000000) ||
        (u >= UINT64_C(0x80000000) && u <= UINT64_C(0x80000050))) {
        return;
    }
    (void)RegCloseKey(csxx_to_hkey(hkey));
#else
    (void)hkey;
#endif
}

#endif // !CSXX_WASM_FREESTANDING
