// C FFI 2.0 dynamic library resolution, unmanaged memory marshaling and
// GC root-frame bridging across native callback re-entrancy.

#if !defined(_WIN32) && !defined(__wasm__)
#include <dlfcn.h>
#endif

static _Thread_local const void *csxx_ffi_active_frame;

const void *csxx_ffi_enter(const void *frame) {
    const void *prev = csxx_ffi_active_frame;
    csxx_ffi_active_frame = frame;
    return prev;
}

void csxx_ffi_leave(const void *prev) {
    csxx_ffi_active_frame = prev;
}

const void *csxx_ffi_current(void) {
    return csxx_ffi_active_frame;
}

// Fixed AOT thunks have separate claim bytes per Invoke signature. No JIT,
// executable allocation or native reference into a moving root frame.
const void *csxx_ffi_bind_delegate(Object *target, const void *const *table,
                                   unsigned char *claims, int32_t count) {
    for (DelegateSlot *s = delegate_slots; s; s = s->next)
        if (s->target == target && s->table == table) return s->entry;
    for (int32_t i = 0; i < count; ++i) {
        if (__atomic_test_and_set(claims + i, __ATOMIC_ACQUIRE)) continue;
        DelegateSlot *s = malloc(sizeof *s);
        if (!s) FAIL("out of memory binding native delegate");
        *s = (DelegateSlot){delegate_slots, target, table[i], table, claims + i};
        delegate_slots = s;
        return s->entry;
    }
    return NULL;
}

void *csxx_ffi_delegate_target(const void *entry) {
    if (csxx_pending) return NULL;
    for (DelegateSlot *s = delegate_slots; s; s = s->next)
        if (s->entry == entry) return s->target;
    return NULL;
}

// GPU host functions may run on a runtime-owned thread or survive the
// caller in a graph. Reject a locally bound weak thunk at submission.
int32_t csxx_ffi_local_delegate(const void *address) {
    for (DelegateSlot *s = delegate_slots; s; s = s->next)
        if (s->entry == address) return 1;
    return 0;
}

typedef struct FfiLibEntry {
    struct FfiLibEntry *next;
    char *name;
    void *handle;
} FfiLibEntry;

static struct {
    volatile char lock;
    FfiLibEntry *head;
} ffi_lib_cache;

static void lock_ffi_libs(void) {
    while (__atomic_test_and_set(&ffi_lib_cache.lock, __ATOMIC_ACQUIRE)) {}
}

static void unlock_ffi_libs(void) {
    __atomic_clear(&ffi_lib_cache.lock, __ATOMIC_RELEASE);
}

static int ffi_has_separator(const char *s) {
    for (; *s; ++s) {
        if (*s == '/' || *s == '\\') return 1;
    }
    return 0;
}

static void *ffi_open_raw(const char *name) {
#if defined(__wasm__)
    (void)name;
    return NULL;
#elif defined(_WIN32)
    int wide_len = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, name, -1, NULL, 0);
    if (wide_len <= 0) return NULL;
    wchar_t *wide = malloc((size_t)wide_len * sizeof(wchar_t));
    if (!wide) return NULL;
    MultiByteToWideChar(CP_UTF8, 0, name, -1, wide, wide_len);
    HMODULE mod = LoadLibraryW(wide);
    free(wide);
    if (mod) return (void *)mod;
    if (!ffi_has_separator(name) && !strchr(name, '.')) {
        size_t n = strlen(name);
        char *cand = malloc(n + 5);
        if (cand) {
            memcpy(cand, name, n);
            memcpy(cand + n, ".dll", 5);
            wide_len = MultiByteToWideChar(CP_UTF8, 0, cand, -1, NULL, 0);
            if (wide_len > 0) {
                wide = malloc((size_t)wide_len * sizeof(wchar_t));
                if (wide) {
                    MultiByteToWideChar(CP_UTF8, 0, cand, -1, wide, wide_len);
                    mod = LoadLibraryW(wide);
                    free(wide);
                }
            }
            free(cand);
        }
    }
    return (void *)mod;
#else
    void *h = dlopen(name, RTLD_NOW | RTLD_LOCAL);
    if (h) return h;
    if (!ffi_has_separator(name)) {
        size_t n = strlen(name);
        char *buf = malloc(n + 32);
        if (buf) {
#ifdef __APPLE__
            const char *const patterns[] = {
                "lib%s.dylib", "%s.dylib", "/usr/lib/lib%s.dylib", NULL
            };
#else
            const char *const patterns[] = {
                "lib%s.so", "%s.so", "lib%s.so.6", "lib%s.so.0", "lib%s.so.1", NULL
            };
#endif
            for (int i = 0; patterns[i] && !h; ++i) {
                snprintf(buf, n + 32, patterns[i], name);
                h = dlopen(buf, RTLD_NOW | RTLD_LOCAL);
            }
            free(buf);
        }
    }
    return h;
#endif
}

static void *ffi_find_symbol(void *handle, const char *symbol, int *found) {
    *found = 0;
#if defined(__wasm__)
    (void)handle;
    (void)symbol;
    return NULL;
#elif defined(_WIN32)
    FARPROC proc = GetProcAddress((HMODULE)handle, symbol);
    if (proc) *found = 1;
    return (void *)(uintptr_t)proc;
#else
    dlerror();
    void *sym = dlsym(handle, symbol);
    const char *err = dlerror();
    if (!err && sym) {
        *found = 1;
        return sym;
    }
    return NULL;
#endif
}

static char *ffi_text_cstr(void *str_obj, int *has_nul) {
    *has_nul = 0;
    Text *t = str_obj;
    if (!t) return NULL;
    if (memchr(t->data, '\0', (size_t)t->bytes)) {
        *has_nul = 1;
        return NULL;
    }
    char *copy = malloc((size_t)t->bytes + 1);
    if (!copy) FAIL("out of memory");
    memcpy(copy, t->data, (size_t)t->bytes);
    copy[t->bytes] = '\0';
    return copy;
}

int64_t csxx_natlib_load(void *path_str, int32_t throw_on_fail) {
    if (!path_str) {
        if (throw_on_fail) runtime_fault(FAULT_NULL_ARGUMENT, "null native library path");
        return 0;
    }
    int has_nul = 0;
    char *name = ffi_text_cstr(path_str, &has_nul);
    if (has_nul || !name || !*name) {
        free(name);
        if (throw_on_fail) runtime_fault(FAULT_ARGUMENT, "invalid native library path");
        return 0;
    }
    void *h = ffi_open_raw(name);
    if (!h && throw_on_fail) {
        char msg[256];
        snprintf(msg, sizeof msg, "Unable to load shared library '%s'.", name);
        free(name);
        runtime_fault(FAULT_DLL_NOT_FOUND, msg);
        return 0;
    }
    free(name);
    return (int64_t)(uintptr_t)h;
}

int64_t csxx_natlib_export(int64_t handle, void *sym_str, int32_t throw_on_fail) {
    if (!handle) {
        if (throw_on_fail) runtime_fault(FAULT_NULL_ARGUMENT, "zero native library handle");
        return 0;
    }
    if (!sym_str) {
        if (throw_on_fail) runtime_fault(FAULT_NULL_ARGUMENT, "null export symbol name");
        return 0;
    }
    int has_nul = 0;
    char *sym = ffi_text_cstr(sym_str, &has_nul);
    if (has_nul || !sym || !*sym) {
        free(sym);
        if (throw_on_fail) runtime_fault(FAULT_ARGUMENT, "invalid export symbol name");
        return 0;
    }
    int found = 0;
    void *addr = ffi_find_symbol((void *)(uintptr_t)handle, sym, &found);
    if (!found && throw_on_fail) {
        char msg[256];
        snprintf(msg, sizeof msg, "Unable to find an entry point named '%s'.", sym);
        free(sym);
        runtime_fault(FAULT_ENTRY_NOT_FOUND, msg);
        return 0;
    }
    free(sym);
    return (int64_t)(uintptr_t)addr;
}

void csxx_natlib_free(int64_t handle) {
    if (!handle) return;
#if defined(_WIN32)
    FreeLibrary((HMODULE)(uintptr_t)handle);
#elif !defined(__wasm__)
    dlclose((void *)(uintptr_t)handle);
#endif
}

void *csxx_ffi_resolve(void **slot, const char *lib_name, const char *sym_name) {
    void *cached = __atomic_load_n(slot, __ATOMIC_ACQUIRE);
    if (cached) return cached;
    lock_ffi_libs();
    cached = __atomic_load_n(slot, __ATOMIC_RELAXED);
    if (cached) {
        unlock_ffi_libs();
        return cached;
    }
    void *handle = NULL;
    for (FfiLibEntry *e = ffi_lib_cache.head; e; e = e->next) {
        if (strcmp(e->name, lib_name) == 0) {
            handle = e->handle;
            break;
        }
    }
    if (!handle) {
        handle = ffi_open_raw(lib_name);
        if (handle) {
            FfiLibEntry *entry = malloc(sizeof(FfiLibEntry));
            size_t len = strlen(lib_name) + 1;
            char *copy = entry ? malloc(len) : NULL;
            if (!entry || !copy) {
                free(entry);
                free(copy);
                unlock_ffi_libs();
                FAIL("out of memory");
            }
            memcpy(copy, lib_name, len);
            entry->name = copy;
            entry->handle = handle;
            entry->next = ffi_lib_cache.head;
            ffi_lib_cache.head = entry;
        }
    }
    if (!handle) {
        unlock_ffi_libs();
        char msg[256];
        snprintf(msg, sizeof msg, "Unable to load shared library '%s'.", lib_name);
        runtime_fault(FAULT_DLL_NOT_FOUND, msg);
        return NULL;
    }
    int found = 0;
    void *fn = ffi_find_symbol(handle, sym_name, &found);
    if (!found || !fn) {
        unlock_ffi_libs();
        char msg[256];
        snprintf(msg, sizeof msg, "Unable to find an entry point named '%s' in '%s'.",
                 sym_name, lib_name);
        runtime_fault(FAULT_ENTRY_NOT_FOUND, msg);
        return NULL;
    }
    __atomic_store_n(slot, fn, __ATOMIC_RELEASE);
    unlock_ffi_libs();
    return fn;
}

int64_t csxx_marshal_alloc(int64_t size) {
    if (size < 0) {
        runtime_fault(FAULT_RANGE, "negative unmanaged allocation size");
        return 0;
    }
    if ((uint64_t)size > (uint64_t)(SIZE_MAX - 1)) {
        runtime_fault(FAULT_OVERFLOW, "unmanaged allocation size overflow");
        return 0;
    }
    size_t actual = size == 0 ? 1 : (size_t)size;
    void *mem = calloc(1, actual);
    if (!mem) FAIL("out of memory");
    return (int64_t)(uintptr_t)mem;
}

void csxx_marshal_free(int64_t ptr) {
    if (ptr) free((void *)(uintptr_t)ptr);
}

int64_t csxx_marshal_str_to_utf8(void *str_obj) {
    if (!str_obj) return 0;
    Text *t = str_obj;
    char *mem = malloc((size_t)t->bytes + 1);
    if (!mem) FAIL("out of memory");
    memcpy(mem, t->data, (size_t)t->bytes);
    mem[t->bytes] = '\0';
    return (int64_t)(uintptr_t)mem;
}

void *csxx_marshal_utf8_to_str(int64_t raw_ptr, int32_t byte_len) {
    if (!raw_ptr) {
        if (byte_len == 0) return new_text(0);
        return NULL;
    }
    const char *p = (const char *)(uintptr_t)raw_ptr;
    size_t len = byte_len < 0 ? strlen(p) : (size_t)byte_len;
    if (len > (size_t)INT32_MAX) {
        runtime_fault(FAULT_OVERFLOW, "UTF-8 string exceeds maximum length");
        return NULL;
    }
    Text *text = decode_utf8(p, (int64_t)len, 0);
    if (!text) {
        runtime_fault(FAULT_FORMAT, "invalid UTF-8 sequence in native memory");
        return NULL;
    }
    return text;
}

int64_t csxx_marshal_read(int64_t raw_ptr, int32_t offset, int32_t width) {
    if (!raw_ptr) {
        runtime_fault(FAULT_NULL, "attempted to read from IntPtr.Zero");
        return 0;
    }
    const unsigned char *p = (const unsigned char *)(uintptr_t)raw_ptr + (ptrdiff_t)offset;
    switch (width) {
        case 1: {
            uint8_t v = 0;
            memcpy(&v, p, 1);
            return (int64_t)v;
        }
        case 2: {
            int16_t v = 0;
            memcpy(&v, p, 2);
            return (int64_t)v;
        }
        case 4: {
            int32_t v = 0;
            memcpy(&v, p, 4);
            return (int64_t)v;
        }
        case 8: {
            int64_t v = 0;
            memcpy(&v, p, 8);
            return v;
        }
        default: {
            intptr_t v = 0;
            memcpy(&v, p, sizeof v);
            return (int64_t)v;
        }
    }
}

void csxx_marshal_write(int64_t raw_ptr, int32_t offset, int32_t width, int64_t value) {
    if (!raw_ptr) {
        runtime_fault(FAULT_NULL, "attempted to write to IntPtr.Zero");
        return;
    }
    unsigned char *p = (unsigned char *)(uintptr_t)raw_ptr + (ptrdiff_t)offset;
    switch (width) {
        case 1: {
            uint8_t v = (uint8_t)value;
            memcpy(p, &v, 1);
            break;
        }
        case 2: {
            int16_t v = (int16_t)value;
            memcpy(p, &v, 2);
            break;
        }
        case 4: {
            int32_t v = (int32_t)value;
            memcpy(p, &v, 4);
            break;
        }
        case 8: {
            memcpy(p, &value, 8);
            break;
        }
        default: {
            intptr_t v = (intptr_t)value;
            memcpy(p, &v, sizeof v);
            break;
        }
    }
}

void csxx_marshal_copy_to_ptr(void *arr_obj, int32_t start_index, int64_t dst_ptr, int32_t length) {
    Array *arr = arr_obj;
    if (!arr || !dst_ptr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null source array or destination pointer in Marshal.Copy");
        return;
    }
    if (start_index < 0 || length < 0 || start_index > arr->length || length > arr->length - start_index) {
        runtime_fault(FAULT_RANGE, "Marshal.Copy range out of bounds");
        return;
    }
    arr = array_storage(arr);
    if (!can_borrow(arr)) return;
    size_t elem = (size_t)arr->stride;
    size_t bytes_to_copy = (size_t)length * elem;
    if (bytes_to_copy) {
        memcpy((void *)(uintptr_t)dst_ptr, arr->data + (size_t)start_index * elem, bytes_to_copy);
    }
}

void csxx_marshal_copy_from_ptr(int64_t src_ptr, void *arr_obj, int32_t start_index, int32_t length) {
    Array *arr = arr_obj;
    if (!arr || !src_ptr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null source pointer or destination array in Marshal.Copy");
        return;
    }
    if (start_index < 0 || length < 0 || start_index > arr->length || length > arr->length - start_index) {
        runtime_fault(FAULT_RANGE, "Marshal.Copy range out of bounds");
        return;
    }
    arr = array_storage(arr);
    if (!can_borrow(arr)) return;
    size_t elem = (size_t)arr->stride;
    size_t bytes_to_copy = (size_t)length * elem;
    if (bytes_to_copy) {
        memcpy(arr->data + (size_t)start_index * elem, (const void *)(uintptr_t)src_ptr, bytes_to_copy);
    }
}
