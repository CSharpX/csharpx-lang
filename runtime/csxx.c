// CSharpX native runtime. Generated LLVM uses opaque pointers and i32 flags.
// The initial CLI profile is single-threaded. Objects live until process exit.
#if defined(_MSC_VER) && !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <ctype.h>
#include <errno.h>
#include <inttypes.h>
#include <limits.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <fcntl.h>
#include <io.h>
#include <wchar.h>
#ifdef _MSC_VER
#pragma comment(lib, "shell32.lib")
#endif
#endif

_Noreturn void csxx_fail(const char *message) {
    size_t length = strlen(message);
    fputs(message, stderr);
    if (!length || message[length - 1] != '\n') fputc('\n', stderr);
    exit(1);
}

#define FAIL(reason) csxx_fail("CSharpX runtime error: " reason)

// A zero-filled arena gives arrays their default values and keeps all returned
// pointers stable. Large requests get their own block. No object can move.
typedef struct Block {
    struct Block *previous;
    size_t used, capacity;
    _Alignas(max_align_t) unsigned char data[];
} Block;

static Block *arena;

static void release_arena(void) {
    while (arena) {
        Block *block = arena;
        arena = block->previous;
        free(block);
    }
}

static void *allocate(size_t size) {
    const size_t alignment = _Alignof(max_align_t);
    if (size > SIZE_MAX - sizeof(Block) - alignment) FAIL("allocation too large");
    size = (size + alignment - 1) / alignment * alignment;
    if (!arena || size > arena->capacity - arena->used) {
        if (!arena && atexit(release_arena) != 0) FAIL("cannot register runtime cleanup");
        size_t capacity = size < 16384 ? 16384 : size;
        Block *block = calloc(1, sizeof(Block) + capacity);
        if (!block) FAIL("out of memory");
        block->previous = arena;
        block->capacity = capacity;
        arena = block;
    }
    void *result = arena->data + arena->used;
    arena->used += size;
    return result;
}

typedef struct {
    int32_t length;
    int64_t stride;
    _Alignas(max_align_t) unsigned char data[];
} Array;

void *csxx_array(int32_t length, int64_t element_size) {
    if (length < 0) FAIL("negative array length");
    if (element_size <= 0 || (size_t)length > (SIZE_MAX - sizeof(Array)) / (size_t)element_size)
        FAIL("invalid array size");
    Array *array = allocate(sizeof(Array) + (size_t)length * (size_t)element_size);
    array->length = length;
    array->stride = element_size;
    return array;
}

int32_t csxx_length(void *value) {
    if (!value) FAIL("null array reference");
    return ((Array *)value)->length;
}

void *csxx_at(void *value, int32_t index, int64_t element_size) {
    Array *array = value;
    if ((uint32_t)index >= (uint32_t)csxx_length(array)) FAIL("array index out of bounds");
    if (element_size != array->stride) FAIL("array element size mismatch");
    return array->data + (size_t)index * (size_t)element_size;
}

typedef struct {
    int32_t bytes, units;
    char data[]; // UTF-8, including possible embedded NULs and a trailing sentinel
} Text;

_Static_assert(offsetof(Text, data) == 8, "LLVM text literal ABI mismatch");

// Accept scalar values only. The C# Length property counts UTF-16 code units.
static int32_t utf16_length(const unsigned char *data, size_t size) {
    int32_t units = 0;
    for (size_t i = 0; i < size;) {
        unsigned first = data[i++];
        ++units;
        if (first < 0x80) continue;
        if (first < 0xc2 || first > 0xf4) FAIL("invalid UTF-8");
        size_t extra = first < 0xe0 ? 1 : first < 0xf0 ? 2 : 3;
        if (extra > size - i) FAIL("incomplete UTF-8 sequence");
        unsigned next = data[i];
        if ((first == 0xe0 && next < 0xa0) || (first == 0xed && next >= 0xa0) ||
            (first == 0xf0 && next < 0x90) || (first == 0xf4 && next >= 0x90))
            FAIL("invalid UTF-8 scalar");
        if (extra == 3) ++units;
        while (extra--) {
            if ((data[i++] & 0xc0) != 0x80) FAIL("invalid UTF-8 continuation");
        }
    }
    return units;
}

static Text *new_text(int64_t bytes) {
    if (bytes < 0 || bytes > INT32_MAX) FAIL("invalid string size");
    Text *text = allocate(sizeof(Text) + (size_t)bytes + 1);
    text->bytes = (int32_t)bytes;
    return text;
}

void *csxx_string(const char *data, int64_t size) {
    Text *text = new_text(size);
    if (size) {
        if (!data) FAIL("null string data");
        text->units = utf16_length((const unsigned char *)data, (size_t)size);
        memcpy(text->data, data, (size_t)size);
    }
    return text;
}

int32_t csxx_strlen(void *value) {
    if (!value) FAIL("null string reference");
    return ((Text *)value)->units;
}

void *csxx_concat(void *left, void *right) {
    Text *a = left, *b = right;
    if (!a) return b ? b : new_text(0);
    if (!b || !b->bytes) return a;
    if (!a->bytes) return b;
    Text *out = new_text((int64_t)a->bytes + b->bytes);
    memcpy(out->data, a->data, (size_t)a->bytes);
    memcpy(out->data + a->bytes, b->data, (size_t)b->bytes);
    out->units = a->units + b->units;
    return out;
}

int32_t csxx_equal(void *left, void *right) {
    Text *a = left, *b = right;
    return a == b || (a && b && a->bytes == b->bytes &&
                      !memcmp(a->data, b->data, (size_t)a->bytes));
}

// Only pass strings to NUL-terminated APIs if they contain no embedded NUL.
static int c_string(const Text *text) {
    return text && !memchr(text->data, 0, (size_t)text->bytes);
}

void *csxx_from_i64(int64_t value) {
    char number[32];
    int length = snprintf(number, sizeof number, "%" PRId64, value);
    return csxx_string(number, length);
}

// C programs start in the "C" locale. Find a precision that round-trips the
// original type, keeping fixed-point notation for small integral powers of ten.
void *csxx_from_double(double value, int32_t single) {
    if (single) value = (float)value;
    if (isnan(value)) return csxx_string("NaN", 3);
    if (isinf(value))
        return value < 0 ? csxx_string("-Infinity", 9) : csxx_string("Infinity", 8);
    char number[64];
    int max_digits = single ? 9 : 17;
    for (int digits = 1; digits <= max_digits; ++digits) {
        int length = snprintf(number, sizeof number, "%.*G", digits, value);
        if (length < 0 || (size_t)length >= sizeof number) FAIL("cannot format number");
        double parsed = single ? (double)strtof(number, NULL) : strtod(number, NULL);
        if (parsed != value) continue;
        char *exp = strchr(number, 'E');
        if (exp && exp[1] == '+' && atoi(exp + 2) < max_digits) continue;
        return csxx_string(number, length);
    }
    FAIL("cannot round-trip number");
}

static int end_of_number(const char *s) {
    while (isspace((unsigned char)*s)) ++s;
    return !*s;
}

int64_t csxx_parse_i64(void *value, int32_t bits) {
    Text *text = value;
    if (!c_string(text) || (bits != 32 && bits != 64)) FAIL("invalid integer");
    char *end;
    errno = 0;
    int64_t number = strtoll(text->data, &end, 10);
    if (end == text->data || !end_of_number(end)) FAIL("invalid integer");
    if (errno == ERANGE || (bits == 32 && (number < INT32_MIN || number > INT32_MAX)))
        FAIL("integer out of range");
    return number;
}

double csxx_parse_double(void *value) {
    Text *text = value;
    if (!c_string(text)) FAIL("invalid floating-point number");
    const char *s = text->data;
    while (isspace((unsigned char)*s)) ++s;
    if (*s == '+' || *s == '-') ++s;
    if (*s == '0' && (s[1] == 'x' || s[1] == 'X')) FAIL("invalid floating-point number");
    char *end;
    double number = strtod(text->data, &end);
    if (end == text->data || !end_of_number(end)) FAIL("invalid floating-point number");
    return number;
}

#ifdef _WIN32
// Keep redirected streams byte-exact. Use UTF-16 for native Windows consoles,
// paths and arguments without changing the console's shared code page.
static HANDLE console(DWORD stream) {
    HANDLE handle = GetStdHandle(stream);
    DWORD mode;
    return GetConsoleMode(handle, &mode) ? handle : NULL;
}

static int wide_input;

// A process started without all three standard handles can have a negative
// descriptor. Passing it to _setmode would invoke the CRT abort handler.
static void set_mode(FILE *stream, int mode) {
    int descriptor = _fileno(stream);
    if (descriptor >= 0 && _setmode(descriptor, mode) < 0)
        FAIL("cannot configure standard stream");
}

static void init_streams(void) {
    static int ready;
    if (ready) return;
    wide_input = console(STD_INPUT_HANDLE) != NULL;
    set_mode(stdin, wide_input ? _O_U16TEXT : _O_BINARY);
    set_mode(stdout, _O_BINARY);
    set_mode(stderr, _O_BINARY);
    ready = 1;
}

static wchar_t *to_wide(const Text *text) {
    wchar_t *data = malloc(((size_t)text->units + 1) * sizeof(wchar_t));
    if (!data) FAIL("out of memory");
    if (text->units && !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text->data,
                                           text->bytes, data, text->units))
        FAIL("UTF-8 conversion failed");
    data[text->units] = 0;
    return data;
}

static Text *from_wide(const wchar_t *data, int units) {
    if (!units) return new_text(0);
    int bytes = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, data, units, NULL, 0, NULL, NULL);
    if (!bytes) FAIL("invalid UTF-16");
    Text *text = new_text(bytes);
    text->units = units;
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, data, units, text->data, bytes, NULL, NULL))
        FAIL("UTF-16 conversion failed");
    return text;
}

// A console write can be partial and very large requests can exhaust the
// console's buffer. Avoid choosing a chunk boundary inside a surrogate pair.
static void write_console(HANDLE handle, const wchar_t *data, DWORD length) {
    while (length) {
        DWORD count = length > 16384 ? 16384 : length;
        if (count < length && IS_HIGH_SURROGATE(data[count - 1])) --count;
        DWORD written;
        if (!WriteConsoleW(handle, data, count, &written, NULL) || !written)
            FAIL("console write failed");
        data += written;
        length -= written;
    }
}
#endif

void *csxx_args(int32_t argc, char **argv) {
#ifdef _WIN32
    init_streams();
    (void)argv;
    int count;
    wchar_t **wide = CommandLineToArgvW(GetCommandLineW(), &count);
    if (!wide) FAIL("cannot read command-line arguments");
    argc = count;
#endif
    Array *args = csxx_array(argc > 0 ? argc - 1 : 0, sizeof(Text *));
    for (int i = 1; i < argc; ++i) {
        Text **slot = csxx_at(args, i - 1, sizeof(Text *));
#ifdef _WIN32
        *slot = from_wide(wide[i], (int)wcslen(wide[i]));
#else
        *slot = csxx_string(argv[i], (int64_t)strlen(argv[i]));
#endif
    }
#ifdef _WIN32
    LocalFree(wide);
#endif
    return args;
}

static int write_text(FILE *out, const Text *text) {
    return !text || fwrite(text->data, 1, (size_t)text->bytes, out) == (size_t)text->bytes;
}

void csxx_print(void *value, int32_t newline, int32_t err) {
    Text *text = value;
#ifdef _WIN32
    init_streams();
    HANDLE handle = console(err ? STD_ERROR_HANDLE : STD_OUTPUT_HANDLE);
    if (handle) {
        if (text && text->units) {
            wchar_t *data = to_wide(text);
            write_console(handle, data, (DWORD)text->units);
            free(data);
        }
        if (newline) write_console(handle, L"\r\n", 2);
        return;
    }
#endif
    FILE *out = err ? stderr : stdout;
    if (!write_text(out, text) || (newline && fputc('\n', out) == EOF) || fflush(out))
        FAIL("console write failed");
}

// Read into a reusable temporary buffer so non-seekable streams work too.
typedef struct {
    char *data;
    size_t size, capacity;
} Buffer;

static void append_bytes(Buffer *buf, const void *bytes, size_t count) {
    if (count > INT32_MAX - buf->size) FAIL("text input too large");
    if (buf->size + count > buf->capacity) {
        size_t capacity = buf->capacity ? buf->capacity * 2 : 256;
        if (capacity < buf->size + count) capacity = buf->size + count;
        char *data = realloc(buf->data, capacity);
        if (!data) FAIL("out of memory");
        buf->capacity = capacity;
        buf->data = data;
    }
    memcpy(buf->data + buf->size, bytes, count);
    buf->size += count;
}

static int next_input(void) {
#ifdef _WIN32
    if (wide_input) {
        wint_t c = fgetwc(stdin);
        return c == WEOF ? EOF : (int)c;
    }
#endif
    return fgetc(stdin);
}

void *csxx_read_line(void) {
#ifdef _WIN32
    init_streams();
#endif
    // Consume an optional LF on the next read. A lone CR can end a line
    // without blocking on another character.
    static int after_cr;
    int c = next_input();
    if (after_cr && c == '\n') c = next_input();
    Buffer buf = {0};
    while (c != EOF && c != '\r' && c != '\n') {
#ifdef _WIN32
        if (wide_input) {
            wchar_t unit = (wchar_t)c;
            append_bytes(&buf, &unit, sizeof unit);
        } else
#endif
        {
            unsigned char byte = (unsigned char)c;
            append_bytes(&buf, &byte, 1);
        }
        c = next_input();
    }
    if (ferror(stdin)) FAIL("console read failed");
    after_cr = c == '\r';
    if (c == EOF && !buf.size) return NULL;
    Text *result;
#ifdef _WIN32
    if (wide_input)
        result = from_wide((const wchar_t *)buf.data, (int)(buf.size / sizeof(wchar_t)));
    else
#endif
        result = csxx_string(buf.data, (int64_t)buf.size);
    free(buf.data);
    return result;
}

int32_t csxx_file_exists(void *name) {
    Text *path = name;
    if (!c_string(path) || !path->bytes) return 0;
#ifdef _WIN32
    wchar_t *wide = to_wide(path);
    DWORD flags = GetFileAttributesW(wide);
    free(wide);
    return flags != INVALID_FILE_ATTRIBUTES && !(flags & FILE_ATTRIBUTE_DIRECTORY);
#else
    struct stat info;
    return !stat(path->data, &info) && !S_ISDIR(info.st_mode);
#endif
}

static FILE *open_file(const Text *path, char mode) {
    if (!c_string(path) || !path->bytes) FAIL("invalid file path");
#ifdef _WIN32
    wchar_t *wide = to_wide(path);
    wchar_t options[] = {(wchar_t)mode, L'b', 0};
    FILE *file = _wfopen(wide, options);
    free(wide);
#else
    char options[] = {mode, 'b', 0};
    FILE *file = fopen(path->data, options);
#endif
    if (!file) {
        fprintf(stderr, "CSharpX runtime error: cannot open '%s': %s\n", path->data, strerror(errno));
        exit(1);
    }
    return file;
}

void *csxx_read_file(void *path) {
    FILE *file = open_file(path, 'r');
    Buffer buf = {0};
    char chunk[8192];
    size_t n;
    while ((n = fread(chunk, 1, sizeof chunk, file))) append_bytes(&buf, chunk, n);
    int failed = ferror(file);
    if (fclose(file) || failed) FAIL("file read failed");
    size_t bom = buf.size >= 3 && !memcmp(buf.data, "\xEF\xBB\xBF", 3) ? 3 : 0;
    Text *text = csxx_string(bom ? buf.data + bom : buf.data, (int64_t)(buf.size - bom));
    free(buf.data);
    return text;
}

void csxx_write_file(void *path, void *contents, int32_t append) {
    FILE *file = open_file(path, append ? 'a' : 'w');
    int ok = write_text(file, contents);
    if (fclose(file) || !ok) FAIL("file write failed");
}
