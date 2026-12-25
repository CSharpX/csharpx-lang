// HTTP requests enter a shared completion loop. The caller's managed heap
// remains private. Native transfers borrow only the copied immutable packet
// of a reserved job. No collector can visit that heap before ready_job.
#ifdef _WIN32
#include <winhttp.h>
#else
#include <curl/curl.h>
#endif

enum { HTTP_BODY_LIMIT = 8 * 1024 * 1024, HTTP_TOKEN_INTERVAL_MS = 10, HTTP_JWT_LIMIT = 8192 };
static const char http_too_large[] = "HTTP response exceeds the 8 MiB limit.";
static const char http_too_large_custom[] = "HTTP response exceeds MaxResponseContentBufferSize.";
static const char http_timeout[] = "HTTP request timed out.";
static const char http_bad_url[] = "Expected an absolute HTTP or HTTPS URL without credentials.";

typedef struct HttpTransfer HttpTransfer;
struct HttpTransfer {
    HttpTransfer *next;
    Job *job;
    Text *url, *payload, *type, *bearer;
    uint8_t *binary_data;
    int32_t binary_size;
    int32_t max_body;
    int has_binary, allow_binary;
    CancelToken *token;
    int64_t deadline;
    Buffer body;
    const char *error;
    long status;
    int canceled, done, put, delete_request;
#ifdef _WIN32
    HINTERNET connection, request;
    wchar_t *header;
    char *chunk;
    DWORD notification, detail, expected;
    int known, closing, registered;
#else
    CURL *easy;
    struct curl_slist *headers;
    int attached;
#endif
};

// Shared queue operations take pool_lock. Only the reactor walks active
// requests or calls a transport API, except its thread-safe wakeup call.
static struct {
    TaskThread thread;
    HttpTransfer *head, *tail;
#ifdef _WIN32
    HANDLE changed;
    HINTERNET session;
#else
    CURLM *multi;
    TaskCondition changed;
#endif
} http_loop;

static const char *http_limit_error(const HttpTransfer *t) {
    return t->max_body == HTTP_BODY_LIMIT ? http_too_large : http_too_large_custom;
}

static int http_append(HttpTransfer *transfer, const char *data, size_t size) {
    size_t limit = (size_t)transfer->max_body;
    if (size > limit - transfer->body.size) {
        transfer->error = http_limit_error(transfer);
        return 0;
    }
    if (size) append_bytes(&transfer->body, data, size);
    return 1;
}

static int http_prefix(const char *text, const char *prefix) {
    while (*prefix) {
        if (tolower((unsigned char)*text) != *prefix) return 0;
        ++text;
        ++prefix;
    }
    return 1;
}

static int http_valid_url(Text *url) {
    if (!c_string(url)) return 0;
    const char *authority;
    if (http_prefix(url->data, "https://")) authority = url->data + 8;
    else if (http_prefix(url->data, "http://")) authority = url->data + 7;
    else return 0;
    for (const unsigned char *p = (const unsigned char *)authority; *p; ++p) {
        if (*p <= ' ' || *p == 127 || *p == '\\') return 0;
    }
    size_t length = strcspn(authority, "/?#");
    return length && *authority != ':' && !memchr(authority, '@', length);
}

// The development listener binds the literal IPv4 loopback address only.
// Require that exact authority (with an optional decimal port) for HTTP.
static int http_literal_loopback(const char *url) {
    static const char local[] = "http://127.0.0.1";
    if (!http_prefix(url, local)) return 0;
    const char *p = url + sizeof local - 1;
    if (*p == ':') {
        ++p;
        int port = 0;
        while (*p >= '0' && *p <= '9') {
            port = port * 10 + *p++ - '0';
            if (port > 65535) return 0;
        }
        if (!port) return 0;
    }
    return !*p || *p == '/' || *p == '?' || *p == '#';
}

// Allow the larger RS256 wire format independently of the shared secret
// limit. Only the receiving service can authenticate the signed contents.
static int http_compact_jwt(const Text *token) {
    if (token->bytes <= 256 || token->bytes > HTTP_JWT_LIMIT || !c_string(token)) return 0;
    const char *p = token->data;
    for (int i = 0; i < 3; i++) {
        size_t n = strspn(p, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_");
        if (!n || n % 4 == 1) return 0;
        p += n;
        if (i == 2) return !*p && n >= 342 && n <= 683;
        if (*p++ != '.') return 0;
    }
    return 0;
}

static const char *http_validate(HttpTransfer *t) {
    if (!http_valid_url(t->url)) return http_bad_url;
    if (t->bearer) {
        if (!valid_bearer_token(t->bearer) && !http_compact_jwt(t->bearer))
            return "Invalid bearer token.";
        if (!http_prefix(t->url->data, "https://") && !http_literal_loopback(t->url->data))
            return "Bearer requests require HTTPS or the literal HTTP loopback address.";
    }
    const Text *method = (Text *)(uintptr_t)t->job->args[0];
    const Text *type = t->type;
    if (!c_string(method)) return "Invalid HTTP method.";
    t->put = !strcmp(method->data, "PUT");
    t->delete_request = !strcmp(method->data, "DELETE");
    if (t->put || !strcmp(method->data, "POST")) {
        if (!t->payload && !t->has_binary) return "Expected HTTP request content.";
        if (!c_string(type) || !type->bytes || type->bytes > INT32_MAX - 14)
            return "Invalid HTTP content type.";
        for (int32_t i = 0; i < type->bytes; ++i) {
            unsigned char byte = (unsigned char)type->data[i];
            if (byte < ' ' || byte > 126) return "Invalid HTTP content type.";
        }
    } else if ((!t->delete_request && strcmp(method->data, "GET")) || t->payload || t->has_binary || type) {
        return "Invalid HTTP method.";
    }
    return NULL;
}

// A single terminal decision belongs to the reactor. A later cancellation
// cannot overwrite an already published response or exception.
static int http_finished(HttpTransfer *t, int64_t now) {
    if (!t->done && !t->error) {
        if (t->token && csxx_cancelled(t->token)) t->canceled = 1;
        else if (t->deadline <= now) t->error = http_timeout;
    }
    return t->done || t->error || t->canceled;
}

static void http_publish(HttpTransfer *t) {
    Job *job = t->job;
    job->external_result = t;
    lock_pool();
    ready_job(job);
    unlock_pool();
}

// The regular worker restores the private job heap before decoding the body.
// An empty array means cancellation. Other replies carry status, body, error.
void *csxx_http_receive(void **raw_out) {
    HttpTransfer *t = running_job ? running_job->external_result : NULL;
    if (!t) FAIL("missing HTTP completion");
    running_job->external_result = NULL;
    if (raw_out) *raw_out = NULL;
    Array *result = text_array(t->canceled ? 0 : 3);
    Text **fields = (Text **)result->data;
    if (!t->canceled) {
        if (!t->error) {
            Buffer body = t->body;
            size_t bom = body.size >= 3 && !memcmp(body.data, "\xef\xbb\xbf", 3) ? 3 : 0;
            fields[1] = decode_utf8(bom ? body.data + bom : body.data, (int64_t)(body.size - bom), 0);
            if (!fields[1] && t->allow_binary) {
                fields[1] = csxx_string("", 0);
            }
            if (!fields[1]) {
                t->error = "HTTP response is not valid UTF-8.";
            } else {
                fields[0] = csxx_from_i64(t->status);
                if (raw_out) {
                    Array *raw = csxx_array((int32_t)body.size, 1, NULL);
                    if (raw && body.size > 0) memcpy(raw->data, body.data, body.size);
                    *raw_out = raw;
                }
            }
        }
        if (t->error) fields[2] = csxx_string(t->error, (int64_t)strlen(t->error));
    }
    free(t->binary_data);
    free(t->body.data);
    free(t);
    return result;
}

#ifdef _WIN32
static const char *http_windows_error(DWORD code) {
    switch (code) {
        case ERROR_WINHTTP_TIMEOUT: return http_timeout;
        case ERROR_WINHTTP_INVALID_URL: return http_bad_url;
        case ERROR_WINHTTP_NAME_NOT_RESOLVED: return "HTTP host name could not be resolved.";
        case ERROR_WINHTTP_CANNOT_CONNECT: return "Could not connect to the HTTP server.";
        case ERROR_WINHTTP_SECURE_FAILURE: return "HTTPS certificate verification failed.";
        default: return "WinHTTP request failed.";
    }
}

static void http_wake(void) {
    if (!SetEvent(http_loop.changed)) FAIL("cannot wake HTTP loop");
}

// Only one operation is outstanding on each handle. Callbacks can run
// inline, so they publish a notification without starting another operation.
// The final HANDLE_CLOSING notification ends WinHTTP's borrow of all buffers.
static SRWLOCK http_notifications = SRWLOCK_INIT;
static void CALLBACK http_notify(HINTERNET handle, DWORD_PTR context, DWORD status,
                                 void *info, DWORD length) {
    (void)handle;
    if (!context || status == WINHTTP_CALLBACK_STATUS_HANDLE_CREATED) return;
    HttpTransfer *t = (HttpTransfer *)context;
    AcquireSRWLockExclusive(&http_notifications);
    t->notification = status;
    t->detail = status == WINHTTP_CALLBACK_STATUS_REQUEST_ERROR
                    ? ((WINHTTP_ASYNC_RESULT *)info)->dwError : length;
    http_wake();
    ReleaseSRWLockExclusive(&http_notifications);
}

static void http_begin(HttpTransfer *t, int timeout) {
    if (!http_loop.session) {
        t->error = "Could not initialize WinHTTP.";
        return;
    }
    wchar_t *address = to_wide(t->url), *path = NULL;
    wchar_t *fragment = wcschr(address, L'#');
    if (fragment) *fragment = 0;
    URL_COMPONENTS parts = {0};
    parts.dwStructSize = sizeof parts;
    parts.dwHostNameLength = parts.dwUrlPathLength = parts.dwExtraInfoLength = (DWORD)-1;
    if (!WinHttpCrackUrl(address, 0, 0, &parts) || !parts.dwHostNameLength ||
        (parts.nScheme != INTERNET_SCHEME_HTTP && parts.nScheme != INTERNET_SCHEME_HTTPS)) {
        t->error = http_bad_url;
        goto done;
    }
    // WinHttpCrackUrl returns slices into address. Preserve the target and
    // query before overwriting the first character following the hostname.
    size_t length = parts.dwUrlPathLength;
    path = malloc((length + parts.dwExtraInfoLength + 2) * sizeof *path);
    if (!path) FAIL("out of memory preparing HTTP request");
    if (length) wmemcpy(path, parts.lpszUrlPath, length);
    else path[length++] = L'/';
    if (parts.dwExtraInfoLength)
        wmemcpy(path + length, parts.lpszExtraInfo, parts.dwExtraInfoLength);
    path[length + parts.dwExtraInfoLength] = 0;
    parts.lpszHostName[parts.dwHostNameLength] = 0;

    t->connection = WinHttpConnect(http_loop.session, parts.lpszHostName, parts.nPort, 0);
    if (!t->connection) goto failed;
    DWORD flags = parts.nScheme == INTERNET_SCHEME_HTTPS ? WINHTTP_FLAG_SECURE : 0;
    const wchar_t *method = t->put ? L"PUT" : t->delete_request ? L"DELETE" :
                            (t->payload || t->has_binary) ? L"POST" : L"GET";
    t->request = WinHttpOpenRequest(t->connection, method, path, NULL,
                                    WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, flags);
    if (!t->request || !WinHttpSetTimeouts(t->request, timeout, timeout, timeout, timeout))
        goto failed;
    DWORD disabled = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES |
                     WINHTTP_DISABLE_AUTHENTICATION;
    if (!WinHttpSetOption(t->request, WINHTTP_OPTION_DISABLE_FEATURE, &disabled, sizeof disabled))
        goto failed;
    if (t->bearer && parts.nScheme == INTERNET_SCHEME_HTTP) {
        WINHTTP_PROXY_INFO direct = { WINHTTP_ACCESS_TYPE_NO_PROXY, NULL, NULL };
        if (!WinHttpSetOption(t->request, WINHTTP_OPTION_PROXY, &direct, sizeof direct)) goto failed;
    }
    DWORD_PTR context = (DWORD_PTR)t;
    if (!WinHttpSetOption(t->request, WINHTTP_OPTION_CONTEXT_VALUE, &context, sizeof context))
        goto failed;
    DWORD notifications = WINHTTP_CALLBACK_FLAG_HANDLES | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR |
                          WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE |
                          WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE | WINHTTP_CALLBACK_FLAG_READ_COMPLETE;
    if (WinHttpSetStatusCallback(t->request, http_notify, notifications, 0) ==
        WINHTTP_INVALID_STATUS_CALLBACK) goto failed;
    t->registered = 1;
    DWORD size = t->has_binary ? (DWORD)t->binary_size : (t->payload ? (DWORD)t->payload->bytes : 0);
    void *body_ptr = t->has_binary ? (size ? (void *)t->binary_data : NULL)
                                   : (size ? (void *)t->payload->data : NULL);
    DWORD header_length = t->type ? (DWORD)t->type->bytes + 14 : 0;
    if (t->bearer) header_length += (t->type ? 2 : 0) + 22 + (DWORD)t->bearer->bytes;
    if (header_length) {
        t->header = malloc(((size_t)header_length + 1) * sizeof(wchar_t));
        if (!t->header) FAIL("out of memory preparing HTTP request");
        wchar_t *p = t->header;
        if (t->type) {
            wmemcpy(p, L"Content-Type: ", 14);
            p += 14;
            for (int32_t i = 0; i < t->type->bytes; ++i) *p++ = (wchar_t)t->type->data[i];
        }
        if (t->bearer) {
            if (t->type) { *p++ = L'\r'; *p++ = L'\n'; }
            wmemcpy(p, L"Authorization: Bearer ", 22);
            p += 22;
            for (int32_t i = 0; i < t->bearer->bytes; ++i) *p++ = (wchar_t)t->bearer->data[i];
        }
        *p = 0;
    }
    if (!WinHttpSendRequest(t->request, t->header, header_length,
                            body_ptr, size, size, context))
        goto failed;
    goto done;
failed:
    t->error = http_windows_error(GetLastError());
done:
    free(path);
    free(address);
}

static void http_progress(HttpTransfer *t, DWORD event, DWORD detail) {
    HINTERNET request = t->request;
    switch (event) {
        case WINHTTP_CALLBACK_STATUS_REQUEST_ERROR:
            t->error = http_windows_error(detail);
            return;
        case WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE:
            if (!WinHttpReceiveResponse(request, NULL)) t->error = http_windows_error(GetLastError());
            return;
        case WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE: {
            DWORD status, len = sizeof status;
            if (!WinHttpQueryHeaders(request, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                                     NULL, &status, &len, NULL)) {
                t->error = http_windows_error(GetLastError());
                return;
            }
            t->status = (long)status;
            len = sizeof t->expected;
            t->known = status != 204 && status != 304 &&
                       WinHttpQueryHeaders(request, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                                           NULL, &t->expected, &len, NULL);
            if (t->known && t->expected > (DWORD)t->max_body) {
                t->error = http_limit_error(t);
                return;
            }
            t->chunk = malloc(16384);
            if (!t->chunk) FAIL("out of memory buffering HTTP response");
            break;
        }
        case WINHTTP_CALLBACK_STATUS_READ_COMPLETE:
            if (!detail) {
                if (t->known && t->expected != t->body.size) t->error = "Incomplete HTTP response.";
                else t->done = 1;
                return;
            }
            if (!http_append(t, t->chunk, detail)) return;
            break;
        default: return;
    }
    // WinHTTP requires a null byte-count pointer for asynchronous reads.
    if (!WinHttpReadData(request, t->chunk, 16384, NULL))
        t->error = http_windows_error(GetLastError());
}

static int http_step(HttpTransfer *t, int64_t now) {
    AcquireSRWLockExclusive(&http_notifications);
    DWORD event = t->notification, detail = t->detail;
    t->notification = 0;
    ReleaseSRWLockExclusive(&http_notifications);
    if (t->closing) {
        if (event != WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING) return 0;
    } else {
        if (!http_finished(t, now)) http_progress(t, event, detail);
        if (!http_finished(t, now)) return 0;
        if (t->request) {
            t->closing = 1;
            if (!WinHttpCloseHandle(t->request)) FAIL("cannot close HTTP request");
            if (t->registered) return 0;
        }
    }
    if (t->connection) WinHttpCloseHandle(t->connection);
    free(t->header);
    free(t->chunk);
    return 1;
}

static void http_poll(int timeout) {
    if (WaitForSingleObject(http_loop.changed, (DWORD)timeout) == WAIT_FAILED)
        FAIL("cannot wait for WinHTTP completion");
}

#else
// Initialize before worker threads can touch curl. Cleanup is registered
// before the main heap, so the loop and every request are gone at exit.
static CURLcode http_init_status;
__attribute__((constructor)) static void http_init(void) {
    http_init_status = curl_global_init(CURL_GLOBAL_DEFAULT);
    if (http_init_status == CURLE_OK && atexit(curl_global_cleanup) != 0)
        FAIL("cannot register HTTP cleanup");
}

static size_t http_write(char *data, size_t width, size_t count, void *context) {
    if (width && count > SIZE_MAX / width) return 0;
    size_t size = width * count;
    return http_append(context, data, size) ? size : 0;
}

static void http_curl_result(HttpTransfer *t, CURLcode code) {
    if (t->error) return;
    if (code == CURLE_OK)
        code = curl_easy_getinfo(t->easy, CURLINFO_RESPONSE_CODE, &t->status);
    switch (code) {
        case CURLE_OK: t->done = 1; break;
        case CURLE_FILESIZE_EXCEEDED: t->error = http_limit_error(t); break;
        case CURLE_OPERATION_TIMEDOUT: t->error = http_timeout; break;
        case CURLE_PEER_FAILED_VERIFICATION: t->error = "HTTPS certificate verification failed."; break;
        default: t->error = curl_easy_strerror(code); break;
    }
}

static void http_begin(HttpTransfer *t, int timeout) {
    if (!http_loop.multi || !(t->easy = curl_easy_init())) {
        t->error = "Could not initialize libcurl.";
        return;
    }
    CURLcode code;
#define HTTP_SET(option, value) do {                  \
    code = curl_easy_setopt(t->easy, option, value);  \
    if (code != CURLE_OK) {                           \
        http_curl_result(t, code);                    \
        return;                                       \
    }                                                 \
} while (0)
    HTTP_SET(CURLOPT_URL, t->url->data);
    HTTP_SET(CURLOPT_USERAGENT, "CSharpX");
    HTTP_SET(CURLOPT_FOLLOWLOCATION, 0L);
    HTTP_SET(CURLOPT_SSL_VERIFYPEER, 1L);
    HTTP_SET(CURLOPT_SSL_VERIFYHOST, 2L);
    HTTP_SET(CURLOPT_NOSIGNAL, 1L);
    HTTP_SET(CURLOPT_TIMEOUT_MS, (long)timeout);
    HTTP_SET(CURLOPT_CONNECTTIMEOUT_MS, (long)timeout);
#if LIBCURL_VERSION_NUM >= 0x073d00
    HTTP_SET(CURLOPT_DISALLOW_USERNAME_IN_URL, 1L);
#endif
#if LIBCURL_VERSION_NUM >= 0x075500
    HTTP_SET(CURLOPT_PROTOCOLS_STR, "http,https");
#else
    HTTP_SET(CURLOPT_PROTOCOLS, (long)(CURLPROTO_HTTP | CURLPROTO_HTTPS));
#endif
    HTTP_SET(CURLOPT_MAXFILESIZE_LARGE, (curl_off_t)t->max_body);
    HTTP_SET(CURLOPT_WRITEFUNCTION, http_write);
    HTTP_SET(CURLOPT_WRITEDATA, t);
    HTTP_SET(CURLOPT_PRIVATE, t);
    if (t->payload || t->has_binary) {
        size_t n = (size_t)t->type->bytes;
        char *header = malloc(n + 15);
        if (!header) FAIL("out of memory preparing HTTP request");
        memcpy(header, "Content-Type: ", 14);
        memcpy(header + 14, t->type->data, n + 1);
        t->headers = curl_slist_append(NULL, header);
        free(header);
        if (!t->headers) {
            t->error = "Out of memory preparing HTTP request.";
            return;
        }
        if (t->has_binary) {
            HTTP_SET(CURLOPT_POSTFIELDSIZE_LARGE, (curl_off_t)t->binary_size);
            HTTP_SET(CURLOPT_POSTFIELDS, t->binary_size ? (const char *)t->binary_data : "");
        } else {
            HTTP_SET(CURLOPT_POSTFIELDSIZE_LARGE, (curl_off_t)t->payload->bytes);
            HTTP_SET(CURLOPT_POSTFIELDS, t->payload->data);
        }
    }
    if (t->bearer) {
        if (http_literal_loopback(t->url->data)) HTTP_SET(CURLOPT_NOPROXY, "127.0.0.1");
        HTTP_SET(CURLOPT_HEADEROPT, (long)CURLHEADER_SEPARATE);
        char header[sizeof "Authorization: Bearer " + HTTP_JWT_LIMIT];
        snprintf(header, sizeof header, "Authorization: Bearer %s", t->bearer->data);
        struct curl_slist *headers = curl_slist_append(t->headers, header);
        if (!headers) {
            t->error = "Out of memory preparing HTTP request.";
            return;
        }
        t->headers = headers;
    }
    if (t->headers) HTTP_SET(CURLOPT_HTTPHEADER, t->headers);
    if (t->put) HTTP_SET(CURLOPT_CUSTOMREQUEST, "PUT");
    if (t->delete_request) HTTP_SET(CURLOPT_CUSTOMREQUEST, "DELETE");
#undef HTTP_SET
    if (curl_multi_add_handle(http_loop.multi, t->easy) == CURLM_OK) t->attached = 1;
    else t->error = "Could not schedule HTTP request.";
}

static void http_drive(HttpTransfer *active) {
    if (!http_loop.multi) return;
    int running;
    CURLMcode result;
    do {
        result = curl_multi_perform(http_loop.multi, &running);
    } while (result == CURLM_CALL_MULTI_PERFORM);
    if (result != CURLM_OK) {
        for (HttpTransfer *t = active; t; t = t->next) t->error = "HTTP transport failed.";
    }
    int remaining;
    CURLMsg *message;
    while ((message = curl_multi_info_read(http_loop.multi, &remaining))) {
        if (message->msg != CURLMSG_DONE) continue;
        char *value = NULL;
        if (curl_easy_getinfo(message->easy_handle, CURLINFO_PRIVATE, &value) != CURLE_OK || !value)
            FAIL("missing HTTP request state");
        http_curl_result((HttpTransfer *)value, message->data.result);
    }
}

static int http_step(HttpTransfer *t, int64_t now) {
    if (!http_finished(t, now)) return 0;
    if (t->attached && curl_multi_remove_handle(http_loop.multi, t->easy) != CURLM_OK)
        FAIL("cannot detach HTTP request");
    if (t->easy) curl_easy_cleanup(t->easy);
    curl_slist_free_all(t->headers);
    return 1;
}

static void http_wake(void) {
    wake_one(&http_loop.changed);
#if LIBCURL_VERSION_NUM >= 0x074400
    if (http_loop.multi) curl_multi_wakeup(http_loop.multi);
#endif
}

static void http_poll(int timeout) {
    int ready;
#if LIBCURL_VERSION_NUM >= 0x074400
    if (curl_multi_poll(http_loop.multi, NULL, 0, timeout, &ready) != CURLM_OK)
        FAIL("cannot poll HTTP requests");
#else
    // Older curl versions have no cross-thread wakeup. Limit the wait so
    // pending submissions can reach the loop even when all sockets are idle.
    if (curl_multi_wait(http_loop.multi, NULL, 0, timeout < 10 ? timeout : 10, &ready) != CURLM_OK)
        FAIL("cannot poll HTTP requests");
    if (!ready) csxx_sleep(1);
#endif
}
#endif

#ifdef _WIN32
static unsigned __stdcall http_reactor(void *unused) {
    http_loop.session = WinHttpOpen(L"CSharpX", WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                                    WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS,
                                    WINHTTP_FLAG_ASYNC);
    if (http_loop.session) {
        DWORD connections = 256;
        WinHttpSetOption(http_loop.session, WINHTTP_OPTION_MAX_CONNS_PER_SERVER,
                         &connections, sizeof connections);
    }
#else
static void *http_reactor(void *unused) {
#endif
    (void)unused;
    HttpTransfer *active = NULL;
    for (;;) {
        lock_pool();
#ifndef _WIN32
        while (!http_loop.head && !active && !pool.stopping) wait_for(&http_loop.changed);
#endif
        HttpTransfer *incoming = http_loop.head;
        http_loop.head = http_loop.tail = NULL;
        int stop = pool.stopping;
        unlock_pool();
        if (stop) break;
        while (incoming) {
            HttpTransfer *t = incoming;
            incoming = t->next;
            t->next = active;
            active = t;
            t->error = http_validate(t);
            int64_t now = task_now();
            if (!http_finished(t, now)) http_begin(t, (int)(t->deadline - now));
        }
#ifndef _WIN32
        http_drive(active);
#endif
        int64_t now = task_now();
        int timeout = 1000;
        HttpTransfer **link = &active;
        while (*link) {
            HttpTransfer *t = *link;
            if (http_step(t, now)) {
                *link = t->next;
                http_publish(t);
                continue;
            }
            link = &t->next;
#ifdef _WIN32
            if (t->closing) continue;
#endif
            if (t->token && timeout > HTTP_TOKEN_INTERVAL_MS) timeout = HTTP_TOKEN_INTERVAL_MS;
            if (t->deadline - now < timeout) timeout = (int)(t->deadline - now);
        }
        if (active) http_poll(timeout);
#ifdef _WIN32
        else http_poll(-1);
#endif
    }
#ifdef _WIN32
    if (http_loop.session) WinHttpCloseHandle(http_loop.session);
#endif
    return 0;
}

// Shutdown runs after every submitted job has finished, including detached
// handles. No transport callback or queue producer can outlive its wakeup.
static void http_stop(void) {
    lock_pool();
    http_wake();
    unlock_pool();
#ifdef _WIN32
    if (WaitForSingleObject(http_loop.thread, INFINITE) != WAIT_OBJECT_0 ||
        !CloseHandle(http_loop.thread)) FAIL("cannot join HTTP loop");
    CloseHandle(http_loop.changed);
#else
    if (pthread_join(http_loop.thread, NULL)) FAIL("cannot join HTTP loop");
    drop_condition(&http_loop.changed);
    if (http_loop.multi) curl_multi_cleanup(http_loop.multi);
#endif
}

// The private SendCoreAsync signature defines this packet. A Task owns the
// native job even when its final managed handle is collected before the reply.
void *csxx_task_start_http(TaskEntry entry, int32_t argc, const uint64_t *args,
                           uint64_t text_mask, int32_t result_ref) {
    if (argc != 10 || text_mask != 55 || !result_ref || !args ||
        (int32_t)args[6] <= 0 || (int32_t)args[7] <= 0)
        FAIL("invalid HTTP task arguments");
    Array *bin_arg = (Array *)(uintptr_t)args[3];
    uint8_t *bin_copy = NULL;
    int32_t bin_len = 0;
    int has_bin = 0;
    if (bin_arg) {
        if (bin_arg->object.kind != GC_ARRAY || bin_arg->stride != 1)
            FAIL("invalid HTTP binary request body");
        Array *storage = array_storage(bin_arg);
        bin_len = bin_arg->length;
        has_bin = 1;
        if (bin_len > 0) {
            bin_copy = malloc((size_t)bin_len);
            if (!bin_copy) FAIL("out of memory copying HTTP request body");
            memcpy(bin_copy, storage->data, (size_t)bin_len);
        }
    }
    uint64_t clean_args[10];
    memcpy(clean_args, args, sizeof clean_args);
    clean_args[3] = 0;
    int64_t deadline = task_now() + (int32_t)args[6];
    Task *task = start_job(entry, argc, clean_args, text_mask, UINT64_C(512), 0, result_ref, 1);
    if (!task) {
        free(bin_copy);
        return NULL;
    }
    Job *job = task->job;
    HttpTransfer *t = calloc(1, sizeof *t);
    if (!t) FAIL("cannot allocate HTTP request");
    t->job = job;
    t->url = (Text *)(uintptr_t)job->args[1];
    t->payload = (Text *)(uintptr_t)job->args[2];
    t->binary_data = bin_copy;
    t->binary_size = bin_len;
    t->has_binary = has_bin;
    t->type = (Text *)(uintptr_t)job->args[4];
    t->bearer = (Text *)(uintptr_t)job->args[5];
    t->max_body = (int32_t)job->args[7];
    t->allow_binary = (int32_t)job->args[8] != 0;
    t->token = (CancelToken *)(uintptr_t)job->args[9];
    t->deadline = deadline;
    lock_pool();
    if (!pool.stop_external) {
#ifdef _WIN32
        http_loop.changed = CreateEventW(NULL, FALSE, FALSE, NULL);
        if (!http_loop.changed) FAIL("cannot create HTTP event");
        http_loop.thread = (HANDLE)_beginthreadex(NULL, 0, http_reactor, NULL, 0, NULL);
        if (!http_loop.thread) FAIL("cannot start HTTP loop");
#else
        init_condition(&http_loop.changed);
        if (http_init_status == CURLE_OK) http_loop.multi = curl_multi_init();
        if (pthread_create(&http_loop.thread, NULL, http_reactor, NULL))
            FAIL("cannot start HTTP loop");
#endif
        pool.stop_external = http_stop;
    }
    if (http_loop.tail) http_loop.tail->next = t;
    else http_loop.head = t;
    http_loop.tail = t;
    http_wake();
    unlock_pool();
    return task;
}
