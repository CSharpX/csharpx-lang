// OpenSSL 3 is optional. The HTTP-only path never loads either library.
// Publish one immutable API table and keep it resident until process exit.
#ifndef _WIN32
#include <dlfcn.h>
#if defined(CSXX_TASKS)
#include <signal.h>
#endif
#endif

typedef struct ssl_st Tls;
typedef struct ssl_ctx_st TlsContext;
typedef struct ssl_method_st TlsMethod;
typedef int (*TlsPassword)(char *, int, int, void *);
enum { TLS_WANT_READ = 2, TLS_WANT_WRITE = 3, TLS_MIN_VERSION = 123, TLS_12 = 0x303, TLS_PEM = 1 };
#define CSXX_TLS_FUNCTIONS(F) \
    F(const TlsMethod *, TLS_server_method, (void)) \
    F(TlsContext *, SSL_CTX_new, (const TlsMethod *)) \
    F(int, SSL_CTX_up_ref, (TlsContext *)) \
    F(void, SSL_CTX_free, (TlsContext *)) \
    F(long, SSL_CTX_ctrl, (TlsContext *, int, long, void *)) \
    F(uint64_t, SSL_CTX_set_options, (TlsContext *, uint64_t)) \
    F(void, SSL_CTX_set_default_passwd_cb, (TlsContext *, TlsPassword)) \
    F(int, SSL_CTX_use_certificate_chain_file, (TlsContext *, const char *)) \
    F(int, SSL_CTX_use_PrivateKey_file, (TlsContext *, const char *, int)) \
    F(int, SSL_CTX_check_private_key, (const TlsContext *)) \
    F(Tls *, SSL_new, (TlsContext *)) \
    F(void, SSL_free, (Tls *)) \
    F(int, SSL_set_fd, (Tls *, int)) \
    F(void, SSL_set_accept_state, (Tls *)) \
    F(int, SSL_get_error, (const Tls *, int)) \
    F(int, SSL_pending, (const Tls *)) \
    F(int, SSL_read, (Tls *, void *, int)) \
    F(int, SSL_peek, (Tls *, void *, int)) \
    F(int, SSL_write, (Tls *, const void *, int)) \
    F(int, SSL_shutdown, (Tls *))

#define TLS_FIELD(ret, name, args) ret (*name) args;
static struct {
    CSXX_TLS_FUNCTIONS(TLS_FIELD)
    void *crypto;
    void (*clear)(void);
    unsigned int (*major)(void);
} tls;
#undef TLS_FIELD

// Caller holds the listener lock. Resolve libcrypto through libssl's
// dependency on Unix, and the corresponding loaded DLL on Windows.
static int tls_load(void) {
    static int ready;
    if (ready) return 1;
#ifdef _WIN32
    const wchar_t *path = _wgetenv(L"CSXX_LIBSSL");
    if (!path || !path[0] || path[1] != L':' || (path[2] != L'\\' && path[2] != L'/')) return 0;
    HMODULE lib = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!lib) return 0;
    HMODULE crypto = GetModuleHandleW(L"libcrypto-3-x64.dll");
    if (!crypto) crypto = GetModuleHandleW(L"libcrypto-3.dll");
    if (!crypto) goto invalid;
#define TLS_SYMBOL(module, symbol) FARPROC address = GetProcAddress(module, symbol)
#else
    const char *path = getenv("CSXX_LIBSSL");
    if (path && path[0] != '/') return 0;
#ifdef __APPLE__
    if (!path) path = "libssl.3.dylib";
#else
    if (!path) path = "libssl.so.3";
#endif
    void *lib = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!lib) return 0;
    void *crypto = lib;
#define TLS_SYMBOL(module, symbol) void *address = dlsym(module, symbol)
#endif
#define TLS_BIND(module, field, symbol) { \
        TLS_SYMBOL(module, symbol); \
        if (!address) goto invalid; \
        memcpy(&tls.field, &address, sizeof address); \
    }
#define TLS_LOAD(ret, name, args) TLS_BIND(lib, name, #name)
    CSXX_TLS_FUNCTIONS(TLS_LOAD)
    TLS_BIND(crypto, clear, "ERR_clear_error")
    TLS_BIND(crypto, major, "OPENSSL_version_major")
#undef TLS_LOAD
#undef TLS_BIND
#undef TLS_SYMBOL
#undef CSXX_TLS_FUNCTIONS
    if (tls.major() != 3) goto invalid;
    tls.crypto = (void *)crypto;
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

static int tls_no_prompt(char *buffer, int size, int writing, void *context) {
    (void)buffer; (void)size; (void)writing; (void)context;
    return 0;
}

static TlsContext *tls_context(Text *chain, Text *key) {
    if (!chain || !key || !chain->bytes || !key->bytes || !c_string(chain) || !c_string(key)) return NULL;
    tls.clear();
    TlsContext *ctx = tls.SSL_CTX_new(tls.TLS_server_method());
    if (!ctx) return NULL;
    tls.SSL_CTX_set_default_passwd_cb(ctx, tls_no_prompt);
    tls.SSL_CTX_set_options(ctx, UINT64_C(1) << 30); // SSL_OP_NO_RENEGOTIATION
    if (tls.SSL_CTX_ctrl(ctx, TLS_MIN_VERSION, TLS_12, NULL) != 1 ||
        tls.SSL_CTX_use_certificate_chain_file(ctx, chain->data) != 1 ||
        tls.SSL_CTX_use_PrivateKey_file(ctx, key->data, TLS_PEM) != 1 ||
        tls.SSL_CTX_check_private_key(ctx) != 1) {
        tls.SSL_CTX_free(ctx);
        tls.clear();
        return NULL;
    }
    return ctx;
}

#ifdef CSXX_TASKS
// All SSL I/O and handshakes run on the nonblocking socket reactor.
// The SSL object borrows the descriptor. Only the listener closes it.
static Tls *tls_begin(TlsContext *ctx, int fd) {
    tls.clear();
    Tls *ssl = tls.SSL_new(ctx);
    if (!ssl) return NULL;
    if (tls.SSL_set_fd(ssl, fd) != 1) {
        tls.SSL_free(ssl);
        return NULL;
    }
    tls.SSL_set_accept_state(ssl);
    return ssl;
}

// Return a positive byte count, zero on EOF/failure, -1 for another poll.
// Read, peek and write can each ask the reactor to wait in either direction.
static int tls_io(Tls *ssl, char *input, const char *output, int size, int peek, int *want) {
    tls.clear();
    int n = output ? tls.SSL_write(ssl, output, size) :
        peek ? tls.SSL_peek(ssl, input, size) : tls.SSL_read(ssl, input, size);
    *want = 0;
    if (n > 0) return n;
    int code = tls.SSL_get_error(ssl, n);
    if (code != TLS_WANT_READ && code != TLS_WANT_WRITE) return 0;
    *want = code;
    return -1;
}
#endif
