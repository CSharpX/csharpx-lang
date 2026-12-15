// Appended to csxx.c only for programs that use System.Net.Http.
// Requests are synchronous. The managed caller turns errors into exceptions.
enum { HTTP_BODY_LIMIT = 8 * 1024 * 1024 };
static const char http_too_large[] = "HTTP response exceeds the 8 MiB limit.";
static const char http_timeout[] = "HTTP request timed out.";
static const char http_bad_url[] = "Expected an absolute HTTP or HTTPS URL without credentials.";

typedef struct {
    Buffer body;
    long status;
    const char *error;
} HttpResponse;

static int http_append(HttpResponse *response, const char *data, size_t size) {
    if (size > HTTP_BODY_LIMIT - response->body.size) {
        response->error = http_too_large;
        return 0;
    }
    if (size) append_bytes(&response->body, data, size);
    return 1;
}

static int http_prefix(const char *text, const char *prefix) {
    while (*prefix) {
        if (tolower((unsigned char)*text++) != *prefix++) return 0;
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

#ifdef _WIN32
#include <winhttp.h>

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

static void http_send(Text *url, Text *payload, Text *header, int timeout, HttpResponse *result) {
    HINTERNET session = NULL, connection = NULL, request = NULL;
    wchar_t *address = to_wide(url), *path = NULL, *headers = header ? to_wide(header) : NULL;
    wchar_t *fragment = wcschr(address, L'#');
    if (fragment) *fragment = 0;
    URL_COMPONENTS parts = {0};
    parts.dwStructSize = sizeof parts;
    parts.dwHostNameLength = parts.dwUrlPathLength = parts.dwExtraInfoLength = (DWORD)-1;
    if (!WinHttpCrackUrl(address, 0, 0, &parts) || !parts.dwHostNameLength ||
        (parts.nScheme != INTERNET_SCHEME_HTTP && parts.nScheme != INTERNET_SCHEME_HTTPS)) {
        result->error = http_bad_url;
        goto done;
    }
    // WinHttpCrackUrl returns slices into address. Preserve the request
    // target, including a query on an otherwise empty path, before splitting.
    size_t length = parts.dwUrlPathLength;
    path = malloc((length + parts.dwExtraInfoLength + 2) * sizeof *path);
    if (!path) {
        result->error = "Out of memory preparing HTTP request.";
        goto done;
    }
    if (length) wmemcpy(path, parts.lpszUrlPath, length);
    else path[length++] = L'/';
    if (parts.dwExtraInfoLength)
        wmemcpy(path + length, parts.lpszExtraInfo, parts.dwExtraInfoLength);
    path[length + parts.dwExtraInfoLength] = 0;
    parts.lpszHostName[parts.dwHostNameLength] = 0;

    ULONGLONG deadline = GetTickCount64() + (DWORD)timeout;
    session = WinHttpOpen(L"CSharpX", WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                          WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
    if (!session || !WinHttpSetTimeouts(session, timeout, timeout, timeout, timeout)) goto failed;
    connection = WinHttpConnect(session, parts.lpszHostName, parts.nPort, 0);
    if (!connection) goto failed;
    DWORD flags = parts.nScheme == INTERNET_SCHEME_HTTPS ? WINHTTP_FLAG_SECURE : 0;
    request = WinHttpOpenRequest(connection, payload ? L"POST" : L"GET", path, NULL,
                                 WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, flags);
    if (!request) goto failed;
    DWORD disabled = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES |
                     WINHTTP_DISABLE_AUTHENTICATION;
    if (!WinHttpSetOption(request, WINHTTP_OPTION_DISABLE_FEATURE, &disabled, sizeof disabled))
        goto failed;
    DWORD size = payload ? (DWORD)payload->bytes : 0;
    if (!WinHttpSendRequest(request, headers, header ? (DWORD)header->units : 0,
                            size ? payload->data : NULL, size, size, 0) ||
        !WinHttpReceiveResponse(request, NULL)) goto failed;
    DWORD status, len = sizeof status;
    if (!WinHttpQueryHeaders(request, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                             NULL, &status, &len, NULL)) goto failed;
    result->status = (long)status;

    DWORD declared = 0;
    len = sizeof declared;
    int known = status != 204 && status != 304 &&
                WinHttpQueryHeaders(request, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                                    NULL, &declared, &len, NULL);
    if (known && declared > HTTP_BODY_LIMIT) {
        result->error = http_too_large;
        goto done;
    }
    // An idle timeout alone lets a slow sequence of chunks run indefinitely.
    for (;;) {
        ULONGLONG now = GetTickCount64();
        if (now >= deadline) {
            result->error = http_timeout;
            goto done;
        }
        DWORD remaining = (DWORD)(deadline - now);
        if (!WinHttpSetOption(request, WINHTTP_OPTION_RECEIVE_TIMEOUT, &remaining, sizeof remaining))
            goto failed;
        char chunk[16384];
        DWORD n;
        if (!WinHttpReadData(request, chunk, sizeof chunk, &n)) goto failed;
        if (!n) break;
        if (!http_append(result, chunk, n)) goto done;
    }
    if (known && declared != result->body.size) result->error = "Incomplete HTTP response.";
    goto done;
failed:
    result->error = http_windows_error(GetLastError());
done:
    if (request) WinHttpCloseHandle(request);
    if (connection) WinHttpCloseHandle(connection);
    if (session) WinHttpCloseHandle(session);
    free(headers);
    free(path);
    free(address);
}

#else
#include <curl/curl.h>

// This translation unit is only linked into HTTP programs. Initialize curl
// before main can start workers. Register cleanup before the heap's exit
// handler so all outstanding requests have joined by the time cleanup runs.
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

static void http_send(Text *url, Text *payload, Text *header, int timeout, HttpResponse *result) {
    CURLcode code = http_init_status;
    if (code != CURLE_OK) {
        result->error = "Could not initialize libcurl.";
        return;
    }
    CURL *client = curl_easy_init();
    struct curl_slist *headers = NULL;
    if (!client) {
        result->error = "Could not create HTTP client.";
        goto done;
    }
#define HTTP_SET(option, value) do {                          \
    code = curl_easy_setopt(client, option, value);            \
    if (code != CURLE_OK) goto done;                          \
} while (0)
    HTTP_SET(CURLOPT_URL, url->data);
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
    HTTP_SET(CURLOPT_MAXFILESIZE_LARGE, (curl_off_t)HTTP_BODY_LIMIT);
    HTTP_SET(CURLOPT_WRITEFUNCTION, http_write);
    HTTP_SET(CURLOPT_WRITEDATA, result);
    if (payload) {
        headers = curl_slist_append(NULL, header->data);
        if (!headers) {
            result->error = "Out of memory preparing HTTP request.";
            goto done;
        }
        HTTP_SET(CURLOPT_HTTPHEADER, headers);
        HTTP_SET(CURLOPT_POSTFIELDSIZE_LARGE, (curl_off_t)payload->bytes);
        HTTP_SET(CURLOPT_POSTFIELDS, payload->data);
    }
#undef HTTP_SET
    code = curl_easy_perform(client);
    if (code == CURLE_OK)
        code = curl_easy_getinfo(client, CURLINFO_RESPONSE_CODE, &result->status);
done:
    if (code == CURLE_FILESIZE_EXCEEDED) result->error = http_too_large;
    if (code == CURLE_OPERATION_TIMEDOUT) result->error = http_timeout;
    if (code == CURLE_PEER_FAILED_VERIFICATION) result->error = "HTTPS certificate verification failed.";
    if (code != CURLE_OK && !result->error) result->error = curl_easy_strerror(code);
    if (client) curl_easy_cleanup(client);
    curl_slist_free_all(headers);
}
#endif

static const char *http_request(Text *method, Text *url, Text *payload, Text *type,
                                int32_t timeout, Text **fields) {
    if (!http_valid_url(url)) return http_bad_url;
    if (timeout <= 0) return "HTTP timeout must be positive.";
    if (!c_string(method)) return "Invalid HTTP method.";
    Text *header = NULL;
    if (!strcmp(method->data, "POST")) {
        if (!payload) return "Expected HTTP request content.";
        if (!c_string(type) || !type->bytes || type->bytes > INT32_MAX - 14)
            return "Invalid HTTP content type.";
        for (int32_t i = 0; i < type->bytes; ++i) {
            unsigned char byte = (unsigned char)type->data[i];
            if (byte < ' ' || byte > 126) return "Invalid HTTP content type.";
        }
        header = csxx_concat(csxx_string("Content-Type: ", 14), type);
    } else if (strcmp(method->data, "GET") || payload || type) {
        return "Invalid HTTP method.";
    }

    HttpResponse response = {0};
    http_send(url, payload, header, timeout, &response);
    if (!response.error) {
        Buffer body = response.body;
        size_t bom = body.size >= 3 && !memcmp(body.data, "\xef\xbb\xbf", 3) ? 3 : 0;
        Text *message = decode_utf8(bom ? body.data + bom : body.data, (int64_t)(body.size - bom), 0);
        if (!message) {
            response.error = "HTTP response is not valid UTF-8.";
        } else {
            fields[0] = csxx_from_i64(response.status);
            fields[1] = message;
        }
    }
    free(response.body.data);
    return response.error;
}

// The managed side expects [status, body, null] or [null, null, error].
void *csxx_http(void *method, void *url, void *payload, void *content_type, int32_t timeout_ms) {
    Array *result = text_array(3);
    Text **fields = (Text **)result->data;
    const char *error = http_request(method, url, payload, content_type, timeout_ms, fields);
    if (error) fields[2] = csxx_string(error, (int64_t)strlen(error));
    return result;
}
