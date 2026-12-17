// Appended to csxx.c for System.Text.Json. Each JsonElement points into an
// immutable source string and a managed array of integer records. The parser
// never stores a native pointer in the records or retains a process-global DOM.
enum {
    JSON_OBJECT = 1, JSON_ARRAY, JSON_STRING, JSON_NUMBER, JSON_TRUE, JSON_FALSE, JSON_NULL
};
enum { JSON_FIELDS = 5, JSON_DEPTH = 64 };

typedef struct {
    const unsigned char *input;
    int32_t size, pos, used, error;
    int32_t *index;
} JsonReader;

static int json_peek(const JsonReader *r) {
    return r->pos == r->size ? -1 : r->input[r->pos];
}

static int json_take(JsonReader *r, int c) {
    if (json_peek(r) != c) return 0;
    ++r->pos;
    return 1;
}

static void json_space(JsonReader *r) {
    while (r->pos < r->size) {
        int c = r->input[r->pos];
        if (c != ' ' && c != '\r' && c != '\n' && c != '\t') break;
        ++r->pos;
    }
}

static int json_hex4(JsonReader *r) {
    int value = 0;
    for (int i = 0; i < 4; ++i) {
        int c = json_peek(r);
        value *= 16;
        if (c >= '0' && c <= '9') value += c - '0';
        else if (c >= 'a' && c <= 'f') value += c - 'a' + 10;
        else if (c >= 'A' && c <= 'F') value += c - 'A' + 10;
        else return -1;
        ++r->pos;
    }
    return value;
}

static int json_escape(JsonReader *r) {
    if (r->pos == r->size) return -1;
    int c = r->input[r->pos++];
    switch (c) {
        case '"': case '\\': case '/': return c;
        case 'b': return '\b';
        case 'f': return '\f';
        case 'n': return '\n';
        case 'r': return '\r';
        case 't': return '\t';
        case 'u': break;
        default: return -1;
    }
    int high = json_hex4(r);
    if (high < 0xd800 || high > 0xdfff) return high;
    if (high >= 0xdc00 || !json_take(r, '\\') || !json_take(r, 'u')) return -1;
    int low = json_hex4(r);
    if (low < 0xdc00 || low > 0xdfff) return -1;
    return 0x10000 + ((high - 0xd800) << 10) + low - 0xdc00;
}

static unsigned char *json_emit_scalar(unsigned char *dest, int c) {
    if (c < 0x80) *dest++ = (unsigned char)c;
    else {
        if (c < 0x800) *dest++ = (unsigned char)(0xc0 | (c >> 6));
        else {
            if (c < 0x10000) *dest++ = (unsigned char)(0xe0 | (c >> 12));
            else {
                *dest++ = (unsigned char)(0xf0 | (c >> 18));
                *dest++ = (unsigned char)(0x80 | ((c >> 12) & 63));
            }
            *dest++ = (unsigned char)(0x80 | ((c >> 6) & 63));
        }
        *dest++ = (unsigned char)(0x80 | (c & 63));
    }
    return dest;
}

// Ordinary bytes already belong to a valid UTF-8 source. Each decoded escape
// occupies fewer bytes than its input, including a pair of UTF-16 escapes.
static int json_string(JsonReader *r, Text *decoded) {
    if (!json_take(r, '"')) return 0;
    unsigned char *dest = decoded ? (unsigned char *)decoded->data : NULL;
    while (r->pos < r->size) {
        int c = r->input[r->pos++];
        if (c == '"') {
            if (decoded) {
                decoded->bytes = (int32_t)(dest - (unsigned char *)decoded->data);
                if (check_utf8((const unsigned char *)decoded->data, (size_t)decoded->bytes,
                               &decoded->units)) return 0;
            }
            return 1;
        }
        if (c < 0x20) return 0;
        if (c == '\\') {
            int scalar = json_escape(r);
            if (scalar < 0) return 0;
            if (dest) dest = json_emit_scalar(dest, scalar);
        } else if (dest) *dest++ = (unsigned char)c;
    }
    return 0;
}

static int json_digits(JsonReader *r) {
    int32_t start = r->pos;
    while (json_peek(r) >= '0' && json_peek(r) <= '9') ++r->pos;
    return start != r->pos;
}

static int json_number(JsonReader *r) {
    json_take(r, '-');
    if (!json_take(r, '0') && !json_digits(r)) return 0;
    if (json_take(r, '.') && !json_digits(r)) return 0;
    if (json_take(r, 'E') || json_take(r, 'e')) {
        if (!json_take(r, '+')) json_take(r, '-');
        if (!json_digits(r)) return 0;
    }
    return 1;
}

static int json_literal(JsonReader *r, const char *word) {
    for (; *word; ++word) {
        if (!json_take(r, *word)) return 0;
    }
    return 1;
}

// Records occur in pre-order. The end of a subtree is the next sibling, so
// traversal can skip a nested value in constant time without slicing strings.
static int json_value(JsonReader *r, int depth) {
    json_space(r);
    if (r->used > INT32_MAX - JSON_FIELDS) {
        r->error = -2;
        return 0;
    }
    int32_t start = r->pos, at = r->used, count = 0;
    r->used += JSON_FIELDS;
    int32_t kind;
    int c = json_peek(r);
    if (c == '{' || c == '[') {
        if (depth >= JSON_DEPTH) {
            r->error = -1;
            return 0;
        }
        kind = c == '{' ? JSON_OBJECT : JSON_ARRAY;
        int closing = c == '{' ? '}' : ']';
        ++r->pos;
        json_space(r);
        if (!json_take(r, closing)) {
            do {
                if (kind == JSON_OBJECT) {
                    json_space(r);
                    if (json_peek(r) != '"' || !json_value(r, depth + 1)) return 0;
                    json_space(r);
                    if (!json_take(r, ':')) return 0;
                }
                if (!json_value(r, depth + 1)) return 0;
                ++count;
                json_space(r);
            } while (json_take(r, ','));
            if (!json_take(r, closing)) return 0;
        }
    } else if (c == '"') {
        if (!json_string(r, NULL)) return 0;
        kind = JSON_STRING;
    } else if (c == 't') {
        if (!json_literal(r, "true")) return 0;
        kind = JSON_TRUE;
    } else if (c == 'f') {
        if (!json_literal(r, "false")) return 0;
        kind = JSON_FALSE;
    } else if (c == 'n') {
        if (!json_literal(r, "null")) return 0;
        kind = JSON_NULL;
    } else {
        if (!json_number(r)) return 0;
        kind = JSON_NUMBER;
    }
    if (r->index) {
        r->index[at] = kind;
        r->index[at + 1] = start;
        r->index[at + 2] = r->pos;
        r->index[at + 3] = r->used;
        r->index[at + 4] = count;
    }
    return 1;
}

// Validate and measure before allocating the index. Malformed input returns a
// two-word error (code, UTF-8 byte position) that JsonElement turns into a throw.
void *csxx_json_scan(void *source) {
    Text *text = source;
    JsonReader r = {0};
    if (text) {
        r.input = (const unsigned char *)text->data;
        r.size = text->bytes;
    }
    int ok = json_value(&r, 0);
    json_space(&r);
    if (!ok || r.pos != r.size) {
        int32_t error[] = {r.error, r.pos};
        Array *bad = csxx_array(2, sizeof(int32_t), NULL);
        memcpy(bad->data, error, sizeof error);
        return bad;
    }
    Array *array = csxx_array(r.used, sizeof(int32_t), NULL);
    r.index = (int32_t *)array->data;
    r.pos = r.used = 0;
    if (!json_value(&r, 0) || r.used != array->length) FAIL("inconsistent JSON index");
    return array;
}

// The JSON scanner has already validated the number grammar. Consume only
// this token, without decoding a temporary string or reading a delimiter.
int32_t csxx_json_integer(void *source, int32_t start, int32_t end, void *output, int32_t bits) {
    Text *text = source;
    int64_t number = 0;
    int valid = text && start >= 0 && end > start && end <= text->bytes &&
        parse_integer_bytes(text->data + start, end - start, bits, &number) == INTEGER_OK;
    store_integer(output, bits, number);
    return valid;
}

// Compare one validated string token with a managed string. Literal runs
// already contain UTF-8, and each escape needs at most four scratch bytes.
int32_t csxx_json_equals(void *source, int32_t start, int32_t end, void *expected) {
    const Text *text = source, *value = expected;
    if (!text || !value || start < 0 || end <= start || end > text->bytes ||
        end - start < 2 || text->data[start] != '"' || text->data[end - 1] != '"') return 0;
    JsonReader r = {(const unsigned char *)text->data, end - 1, start + 1, 0, 0, NULL};
    int32_t at = 0;
    while (r.pos < r.size) {
        const unsigned char *p = r.input + r.pos;
        const unsigned char *slash = memchr(p, '\\', (size_t)(r.size - r.pos));
        int32_t count = slash ? (int32_t)(slash - p) : r.size - r.pos;
        if (count > value->bytes - at || memcmp(p, value->data + at, (size_t)count)) return 0;
        at += count;
        if (!slash) break;
        r.pos += count + 1;
        int scalar = json_escape(&r);
        if (scalar < 0) return 0;
        unsigned char bytes[4];
        count = (int32_t)(json_emit_scalar(bytes, scalar) - bytes);
        if (count > value->bytes - at || memcmp(bytes, value->data + at, (size_t)count)) return 0;
        at += count;
    }
    return at == value->bytes;
}

void *csxx_json_text(void *source, int32_t start, int32_t end, int32_t decode) {
    Text *text = source;
    if (!text || start < 0 || end < start || end > text->bytes) return NULL;
    if (!decode) return decode_utf8(text->data + start, end - start, 0);
    if (end - start < 2 || text->data[start] != '"' || text->data[end - 1] != '"') return NULL;
    JsonReader r = {(const unsigned char *)text->data, end, start, 0, 0, NULL};
    Text *result = new_text(end - start - 2);
    if (!json_string(&r, result) || r.pos != end) return NULL;
    return result;
}

void *csxx_json_quote(void *source) {
    Text *text = source;
    if (!text) return csxx_string("null", 4);
    int64_t bytes = 2;
    for (int32_t i = 0; i < text->bytes; ++i) {
        unsigned char c = (unsigned char)text->data[i];
        if (c < 0x20) bytes += 6;
        else bytes += c == '\\' || c == '"' ? 2 : 1;
    }
    if (bytes > INT32_MAX) return NULL;
    Text *out = new_text(bytes);
    out->units = text->units + (int32_t)(bytes - text->bytes);
    char *dest = out->data;
    *dest++ = '"';
    for (int32_t i = 0; i < text->bytes; ++i) {
        unsigned char c = (unsigned char)text->data[i];
        if (c < 0x20) {
            static const char hex[] = "0123456789abcdef";
            *dest++ = '\\';
            *dest++ = 'u';
            *dest++ = '0';
            *dest++ = '0';
            *dest++ = hex[c >> 4];
            *dest++ = hex[c & 15];
        } else {
            if (c == '"' || c == '\\') *dest++ = '\\';
            *dest++ = text->data[i];
        }
    }
    *dest = '"';
    return out;
}
