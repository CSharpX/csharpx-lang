// A single compact JWS profile. OpenSSL 3 supplies key parsing, base64
// decoding and RS256 verification. The policy in Jwt.csxx checks the signed
// header and claims before exposing a subject or any scopes.
#include <time.h>

typedef struct bio_st JwtBio;
typedef struct evp_pkey_st JwtKey;
typedef struct evp_pkey_ctx_st JwtKeyContext;
typedef struct evp_md_st JwtDigest;
typedef struct evp_md_ctx_st JwtContext;
typedef struct engine_st JwtEngine;
enum { JWT_LIMIT = 8192, JWT_PEM_LIMIT = 4096, JWT_PKCS1_PADDING = 1 };

#define JWT_API(F) \
    F(JwtBio *, BIO_new_mem_buf, (const void *, int)) \
    F(int, BIO_free, (JwtBio *)) \
    F(JwtKey *, PEM_read_bio_PUBKEY, (JwtBio *, JwtKey **, TlsPassword, void *)) \
    F(int, EVP_PKEY_is_a, (const JwtKey *, const char *)) \
    F(int, EVP_PKEY_get_bits, (const JwtKey *)) \
    F(int, EVP_PKEY_up_ref, (JwtKey *)) \
    F(void, EVP_PKEY_free, (JwtKey *)) \
    F(JwtContext *, EVP_MD_CTX_new, (void)) \
    F(void, EVP_MD_CTX_free, (JwtContext *)) \
    F(const JwtDigest *, EVP_sha256, (void)) \
    F(int, EVP_DigestVerifyInit, (JwtContext *, JwtKeyContext **, const JwtDigest *, JwtEngine *, JwtKey *)) \
    F(int, EVP_PKEY_CTX_set_rsa_padding, (JwtKeyContext *, int)) \
    F(int, EVP_DigestVerify, (JwtContext *, const unsigned char *, size_t, const unsigned char *, size_t)) \
    F(int, EVP_DecodeBlock, (unsigned char *, const unsigned char *, int))

#define JWT_FIELD(type, name, args) type (*name) args;
static struct { JWT_API(JWT_FIELD) } jwt;
#undef JWT_FIELD

// Called under listener_lock. Use the crypto module already resolved by TLS.
static int jwt_load(void) {
    static int ready;
    if (ready) return 1;
    if (!tls_load()) return 0;
#ifdef _WIN32
#define JWT_SYMBOL(name) FARPROC symbol = GetProcAddress((HMODULE)tls.crypto, #name)
#else
#define JWT_SYMBOL(name) void *symbol = dlsym(tls.crypto, #name)
#endif
#define JWT_BIND(type, name, args) { \
        JWT_SYMBOL(name); \
        if (!symbol) return 0; \
        memcpy(&jwt.name, &symbol, sizeof symbol); \
    }
    JWT_API(JWT_BIND)
#undef JWT_BIND
#undef JWT_SYMBOL
#undef JWT_API
    ready = 1;
    return 1;
}

// A bounded last-key cache holds one public key and no managed pointers.
// Each caller owns a reference. Verification and key parsing run off-lock.
static JwtKey *jwt_public_key(const Text *pem) {
    static const char begin[] = "-----BEGIN PUBLIC KEY-----";
    static const char end[] = "-----END PUBLIC KEY-----";
    static char saved[JWT_PEM_LIMIT];
    static int saved_size;
    static JwtKey *cached;
    if (!pem || pem->bytes > JWT_PEM_LIMIT || !c_string(pem) ||
        strncmp(pem->data, begin, sizeof begin - 1)) return NULL;
    const char *body = pem->data + sizeof begin - 1;
    if ((*body != '\n' && *body != '\r') || strstr(body, "-----BEGIN ")) return NULL;
    const char *tail = strstr(pem->data, end);
    if (!tail) return NULL;
    tail += sizeof end - 1;
    if (tail[strspn(tail, "\r\n")]) return NULL;
    listener_lock();
    if (!jwt_load()) {
        listener_unlock();
        return NULL;
    }
    tls.clear();
    if (cached && saved_size == pem->bytes && !memcmp(saved, pem->data, (size_t)pem->bytes)) {
        JwtKey *key = jwt.EVP_PKEY_up_ref(cached) == 1 ? cached : NULL;
        listener_unlock();
        return key;
    }
    listener_unlock();

    JwtBio *bio = jwt.BIO_new_mem_buf(pem->data, pem->bytes);
    if (!bio) return NULL;
    JwtKey *key = jwt.PEM_read_bio_PUBKEY(bio, NULL, tls_no_prompt, NULL);
    jwt.BIO_free(bio);
    if (!key) return NULL;
    int bits = jwt.EVP_PKEY_get_bits(key);
    if (bits < 2048 || bits > 4096 || jwt.EVP_PKEY_is_a(key, "RSA") != 1 ||
        jwt.EVP_PKEY_is_a(key, "RSA-PSS") == 1 ||
        jwt.EVP_PKEY_up_ref(key) != 1) {
        jwt.EVP_PKEY_free(key);
        return NULL;
    }
    listener_lock();
    JwtKey *old = cached;
    cached = key;
    saved_size = pem->bytes;
    memcpy(saved, pem->data, (size_t)pem->bytes);
    listener_unlock();
    jwt.EVP_PKEY_free(old);
    return key;
}

// Translate only canonical unpadded base64url. Reject nonzero unused bits
// before calling EVP_DecodeBlock, which also accepts other encodings.
static int jwt_decode(const char *data, int size, unsigned char *out) {
    static const char alphabet[] =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    unsigned char input[JWT_LIMIT + 4];
    if (size < 2 || size > JWT_LIMIT || size % 4 == 1) return -1;
    int last = 0;
    for (int i = 0; i < size; ++i) {
        const char *at = strchr(alphabet, data[i]);
        if (!at || !*at) return -1;
        last = (int)(at - alphabet);
        input[i] = last == 62 ? '+' : last == 63 ? '/' : (unsigned char)data[i];
    }
    int padding = (4 - size % 4) % 4;
    if ((padding == 1 && (last & 3)) || (padding == 2 && (last & 15))) return -1;
    memset(input + size, '=', (size_t)padding);
    int bytes = jwt.EVP_DecodeBlock(out, input, size + padding);
    return bytes > padding ? bytes - padding : -1;
}

static int jwt_signed_parts(JwtContext *ctx, const Text *authorization, Text **parts) {
    if (!authorization || authorization->bytes < 8 || authorization->data[6] != ' ') return 0;
    for (int i = 0; i < 6; ++i)
        if ((authorization->data[i] | 32) != "bearer"[i]) return 0;
    const char *input = authorization->data + 7;
    const char *end = authorization->data + authorization->bytes;
    while (input < end && *input == ' ') ++input;
    if (end - input > JWT_LIMIT) return 0;
    const char *first = memchr(input, '.', (size_t)(end - input));
    if (!first) return 0;
    const char *second = memchr(first + 1, '.', (size_t)(end - first - 1));
    if (!second) return 0;
    unsigned char decoded[JWT_LIMIT];
    int size = jwt_decode(second + 1, (int)(end - second - 1), decoded);
    if (size < 256 || size > 512 ||
        jwt.EVP_DigestVerify(ctx, decoded, (size_t)size, (const unsigned char *)input,
                             (size_t)(second - input)) != 1) return 0;
    size = jwt_decode(input, (int)(first - input), decoded);
    if (size < 1 || !(parts[0] = decode_utf8((const char *)decoded, size, 0))) return 0;
    size = jwt_decode(first + 1, (int)(second - first - 1), decoded);
    return size > 0 && (parts[1] = decode_utf8((const char *)decoded, size, 0)) != NULL;
}

// A null output asks only whether this configuration supports RS256.
// A successful signature returns the current Unix time for claim checks.
int64_t csxx_jwt_verify(const Text *pem, const Text *authorization, Array *output) {
    if (output && (output->object.kind != GC_ARRAY || output->length != 2 ||
                   output->stride != sizeof(Text *))) FAIL("invalid JWT output buffer");
    JwtKey *key = jwt_public_key(pem);
    if (!key) return -1;
    JwtContext *ctx = jwt.EVP_MD_CTX_new();
    JwtKeyContext *params = NULL;
    int64_t result = -1;
    if (ctx && jwt.EVP_DigestVerifyInit(ctx, &params, jwt.EVP_sha256(), NULL, key) == 1 &&
        params && jwt.EVP_PKEY_CTX_set_rsa_padding(params, JWT_PKCS1_PADDING) == 1) {
        if (!output) result = 0;
        else if (jwt_signed_parts(ctx, authorization, (Text **)output->data))
            result = (int64_t)time(NULL);
    }
    jwt.EVP_MD_CTX_free(ctx);
    jwt.EVP_PKEY_free(key);
    tls.clear();
    return result;
}

int32_t csxx_jwt_text(const Text *value, int32_t scope) {
    if (!value || value->bytes < 1 || value->bytes > (scope ? 64 : 256)) return 0;
    if (scope)
        return strspn(value->data, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_:.-/") ==
               (size_t)value->bytes;
    return listener_visible(value->data, 0) && c_string(value);
}

int64_t csxx_rate_clock(void) {
    return listener_now();
}
