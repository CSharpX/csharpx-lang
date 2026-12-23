// Cross-platform Native AOT COM Interop runtime for CSharpX.
// Compiles cleanly in both Managed/Hybrid (alongside csxx.c) and Freestanding
// (--no-gc, alongside freestanding.c) with zero GC heap dependencies.
//
// Each COM RCW handle is a permanent CsxxComSlot whose header mirrors Object
// with kind == 0 (GC_LITERAL), so Immix GC mark() safely ignores it while
// deterministic Dispose() / Marshal.ReleaseComObject() atomically detaches
// and releases the underlying IUnknown* without risk of double-Release or UAF.

#if defined(_WIN32) && (defined(_M_IX86) || defined(__i386__))
#define CSXX_COM_STDCALL __stdcall
#else
#define CSXX_COM_STDCALL
#endif

typedef struct CsxxIUnknown CsxxIUnknown;

typedef struct CsxxIUnknownVtbl {
    int32_t (CSXX_COM_STDCALL *QueryInterface)(void *self, const uint8_t *riid, void **ppvObject);
    uint32_t (CSXX_COM_STDCALL *AddRef)(void *self);
    uint32_t (CSXX_COM_STDCALL *Release)(void *self);
} CsxxIUnknownVtbl;

struct CsxxIUnknown {
    const CsxxIUnknownVtbl *lpVtbl;
};

typedef struct CsxxComSlot {
    void *gc_r0, *gc_r1;
    uint64_t gc_r2;
    uint16_t gc_kind;  // Always 0 (GC_LITERAL)
    uint16_t gc_flags; // Always 0
    uint32_t gc_id;    // Always 0
    _Atomic uintptr_t punk;
} CsxxComSlot;

typedef struct CsxxComTextHeader {
    void *r0, *r1;
    uint64_t r2;
    uint16_t r3, r4;
    uint32_t r5;
    int32_t bytes, units;
    char data[];
} CsxxComTextHeader;

#if UINTPTR_MAX == UINT64_MAX
_Static_assert(offsetof(CsxxComTextHeader, data) == 40, "COM Text ABI mismatch on 64-bit");
_Static_assert(offsetof(CsxxComSlot, punk) == 32, "COM slot header ABI mismatch on 64-bit");
#else
_Static_assert(offsetof(CsxxComTextHeader, data) == 32, "COM Text ABI mismatch on 32-bit");
_Static_assert(offsetof(CsxxComSlot, punk) == 24, "COM slot header ABI mismatch on 32-bit");
#endif

typedef struct CsxxComSlotChunk {
    struct CsxxComSlotChunk *next;
    size_t used;
    CsxxComSlot slots[256];
} CsxxComSlotChunk;

typedef int32_t (CSXX_COM_STDCALL *CsxxComFactoryFn)(const uint8_t *riid, void **ppv);

typedef struct CsxxComFactoryEntry {
    uint8_t clsid[16];
    CsxxComFactoryFn fn;
    int active;
} CsxxComFactoryEntry;

static _Atomic int csxx_com_spin = 0;
static CsxxComSlotChunk *csxx_com_chunks = NULL;
static CsxxComFactoryEntry *csxx_com_factories = NULL;
static size_t csxx_com_factory_count = 0;
static size_t csxx_com_factory_cap = 0;

static void csxx_com_lock(void) {
    while (atomic_exchange_explicit(&csxx_com_spin, 1, memory_order_acquire) != 0) {
    }
}

static void csxx_com_unlock(void) {
    atomic_store_explicit(&csxx_com_spin, 0, memory_order_release);
}

void *csxx_com_adopt(void *raw_punk) {
    if (!raw_punk) return NULL;
    csxx_com_lock();
    CsxxComSlotChunk *chunk = csxx_com_chunks;
    if (!chunk || chunk->used >= 256u) {
        chunk = (CsxxComSlotChunk *)calloc(1u, sizeof(CsxxComSlotChunk));
        if (!chunk) {
            csxx_com_unlock();
            FAIL("out of memory allocating COM RCW slot");
        }
        chunk->next = csxx_com_chunks;
        csxx_com_chunks = chunk;
    }
    CsxxComSlot *slot = &chunk->slots[chunk->used++];
    atomic_init(&slot->punk, (uintptr_t)raw_punk);
    csxx_com_unlock();
    return (void *)slot;
}

void csxx_com_register_factory(uint64_t clsid_lo, uint64_t clsid_hi, int64_t raw_fn) {
    uint8_t clsid[16];
    memcpy(clsid, &clsid_lo, 8);
    memcpy(clsid + 8, &clsid_hi, 8);
    CsxxComFactoryFn fn = (CsxxComFactoryFn)(uintptr_t)raw_fn;
    csxx_com_lock();
    for (size_t i = 0; i < csxx_com_factory_count; ++i) {
        if (memcmp(csxx_com_factories[i].clsid, clsid, 16) == 0) {
            csxx_com_factories[i].fn = fn;
            csxx_com_factories[i].active = (fn != NULL);
            csxx_com_unlock();
            return;
        }
    }
    if (fn != NULL) {
        if (csxx_com_factory_count == csxx_com_factory_cap) {
            size_t new_cap = csxx_com_factory_cap ? csxx_com_factory_cap * 2u : 16u;
            CsxxComFactoryEntry *next = (CsxxComFactoryEntry *)malloc(new_cap * sizeof(CsxxComFactoryEntry));
            if (!next) {
                csxx_com_unlock();
                FAIL("out of memory registering COM factory");
            }
            if (csxx_com_factories) {
                memcpy(next, csxx_com_factories, csxx_com_factory_count * sizeof(CsxxComFactoryEntry));
                free(csxx_com_factories);
            }
            csxx_com_factories = next;
            csxx_com_factory_cap = new_cap;
        }
        CsxxComFactoryEntry *e = &csxx_com_factories[csxx_com_factory_count++];
        memcpy(e->clsid, clsid, 16);
        e->fn = fn;
        e->active = 1;
    }
    csxx_com_unlock();
}

static CsxxComFactoryFn csxx_com_find_factory(const uint8_t *clsid) {
    CsxxComFactoryFn found = NULL;
    csxx_com_lock();
    for (size_t i = 0; i < csxx_com_factory_count; ++i) {
        if (csxx_com_factories[i].active && memcmp(csxx_com_factories[i].clsid, clsid, 16) == 0) {
            found = csxx_com_factories[i].fn;
            break;
        }
    }
    csxx_com_unlock();
    return found;
}

#ifdef _WIN32
typedef int32_t (WINAPI *CsxxCoInitializeExFn)(void *, uint32_t);
typedef int32_t (WINAPI *CsxxCoCreateInstanceFn)(const uint8_t *, void *, uint32_t, const uint8_t *, void **);
typedef void *(WINAPI *CsxxCoTaskMemAllocFn)(size_t);
typedef void (WINAPI *CsxxCoTaskMemFreeFn)(void *);
typedef void *(WINAPI *CsxxSysAllocStringByteLenFn)(const char *, uint32_t);
typedef void (WINAPI *CsxxSysFreeStringFn)(void *);
typedef uint32_t (WINAPI *CsxxSysStringByteLenFn)(void *);

static _Atomic int csxx_ole_loaded = 0;
static CsxxCoInitializeExFn csxx_pCoInitializeEx = NULL;
static CsxxCoCreateInstanceFn csxx_pCoCreateInstance = NULL;
static CsxxCoTaskMemAllocFn csxx_pCoTaskMemAlloc = NULL;
static CsxxCoTaskMemFreeFn csxx_pCoTaskMemFree = NULL;
static CsxxSysAllocStringByteLenFn csxx_pSysAllocStringByteLen = NULL;
static CsxxSysFreeStringFn csxx_pSysFreeString = NULL;
static CsxxSysStringByteLenFn csxx_pSysStringByteLen = NULL;
static _Thread_local int csxx_com_thread_ready = 0;

static void csxx_ensure_ole(void) {
    if (atomic_load_explicit(&csxx_ole_loaded, memory_order_acquire)) return;
    csxx_com_lock();
    if (!atomic_load_explicit(&csxx_ole_loaded, memory_order_relaxed)) {
        HMODULE ole32 = LoadLibraryW(L"ole32.dll");
        if (ole32) {
            csxx_pCoInitializeEx = (CsxxCoInitializeExFn)(void *)GetProcAddress(ole32, "CoInitializeEx");
            csxx_pCoCreateInstance = (CsxxCoCreateInstanceFn)(void *)GetProcAddress(ole32, "CoCreateInstance");
            csxx_pCoTaskMemAlloc = (CsxxCoTaskMemAllocFn)(void *)GetProcAddress(ole32, "CoTaskMemAlloc");
            csxx_pCoTaskMemFree = (CsxxCoTaskMemFreeFn)(void *)GetProcAddress(ole32, "CoTaskMemFree");
        }
        HMODULE oleaut32 = LoadLibraryW(L"oleaut32.dll");
        if (oleaut32) {
            csxx_pSysAllocStringByteLen =
                (CsxxSysAllocStringByteLenFn)(void *)GetProcAddress(oleaut32, "SysAllocStringByteLen");
            csxx_pSysFreeString = (CsxxSysFreeStringFn)(void *)GetProcAddress(oleaut32, "SysFreeString");
            csxx_pSysStringByteLen = (CsxxSysStringByteLenFn)(void *)GetProcAddress(oleaut32, "SysStringByteLen");
        }
        atomic_store_explicit(&csxx_ole_loaded, 1, memory_order_release);
    }
    csxx_com_unlock();
}
#endif

static void *csxx_cotaskmem_alloc_bytes(size_t cb) {
    size_t actual = cb == 0 ? 2u : cb;
#ifdef _WIN32
    csxx_ensure_ole();
    void *p = csxx_pCoTaskMemAlloc ? csxx_pCoTaskMemAlloc(actual) : malloc(actual);
#else
    void *p = malloc(actual);
#endif
    if (!p) FAIL("out of memory in CoTaskMemAlloc");
    return p;
}

void csxx_free_cotaskmem(int64_t raw_ptr) {
    if (!raw_ptr) return;
    void *p = (void *)(uintptr_t)raw_ptr;
#ifdef _WIN32
    csxx_ensure_ole();
    if (csxx_pCoTaskMemFree) {
        csxx_pCoTaskMemFree(p);
        return;
    }
#endif
    free(p);
}

static uint16_t *csxx_bstr_alloc_units(size_t u16_units) {
    if (u16_units > (size_t)(UINT32_MAX / 2u - 4u)) FAIL("BSTR allocation overflow");
    uint32_t byte_len = (uint32_t)(u16_units * 2u);
#ifdef _WIN32
    csxx_ensure_ole();
    if (csxx_pSysAllocStringByteLen) {
        uint16_t *b = (uint16_t *)csxx_pSysAllocStringByteLen(NULL, byte_len);
        if (!b) FAIL("out of memory in SysAllocStringByteLen");
        b[u16_units] = 0;
        return b;
    }
#endif
    uint8_t *raw = (uint8_t *)malloc(4u + (size_t)byte_len + 2u);
    if (!raw) FAIL("out of memory allocating BSTR");
    memcpy(raw, &byte_len, 4u);
    uint16_t *payload = (uint16_t *)(raw + 4u);
    payload[u16_units] = 0;
    return payload;
}

void csxx_free_bstr(int64_t raw_ptr) {
    if (!raw_ptr) return;
    void *p = (void *)(uintptr_t)raw_ptr;
#ifdef _WIN32
    csxx_ensure_ole();
    if (csxx_pSysFreeString) {
        csxx_pSysFreeString(p);
        return;
    }
#endif
    free((uint8_t *)p - 4u);
}

static size_t csxx_bstr_unit_len(const uint16_t *bstr) {
#ifdef _WIN32
    csxx_ensure_ole();
    if (csxx_pSysStringByteLen) {
        return (size_t)(csxx_pSysStringByteLen((void *)bstr) / 2u);
    }
#endif
    uint32_t byte_len = 0;
    memcpy(&byte_len, (const uint8_t *)bstr - 4u, 4u);
    return (size_t)(byte_len / 2u);
}

void *csxx_com_create(const uint8_t *clsid, const uint8_t *iid, int32_t *out_hr) {
    CsxxComFactoryFn factory = csxx_com_find_factory(clsid);
    if (factory) {
        void *punk = NULL;
        int32_t hr = factory(iid, &punk);
        if (hr < 0) {
            *out_hr = hr;
            return NULL;
        }
        if (!punk) {
            *out_hr = (int32_t)0x80004005u; // E_FAIL
            return NULL;
        }
        *out_hr = hr;
        return csxx_com_adopt(punk);
    }
#ifdef _WIN32
    csxx_ensure_ole();
    if (!csxx_pCoCreateInstance) {
        *out_hr = (int32_t)0x80004005u;
        return NULL;
    }
    if (!csxx_com_thread_ready && csxx_pCoInitializeEx) {
        int32_t init_hr = csxx_pCoInitializeEx(NULL, 0x0u /* COINIT_MULTITHREADED */);
        if (init_hr >= 0 || init_hr == (int32_t)0x80010106u /* RPC_E_CHANGED_MODE */) {
            csxx_com_thread_ready = 1;
        }
    }
    void *punk = NULL;
    // CLSCTX_INPROC_SERVER (0x1) | CLSCTX_LOCAL_SERVER (0x4)
    int32_t hr = csxx_pCoCreateInstance(clsid, NULL, 0x5u, iid, &punk);
    if (hr < 0) {
        *out_hr = hr;
        return NULL;
    }
    if (!punk) {
        *out_hr = (int32_t)0x80004005u;
        return NULL;
    }
    *out_hr = hr;
    return csxx_com_adopt(punk);
#else
    (void)iid;
    *out_hr = (int32_t)0x80040154u; // REGDB_E_CLASSNOTREG
    return NULL;
#endif
}

void *csxx_com_require_punk(void *slot_ptr, int32_t *out_hr) {
    if (!slot_ptr) {
        *out_hr = (int32_t)0x80004003u; // E_POINTER
        return NULL;
    }
    uintptr_t raw = atomic_load_explicit(&((CsxxComSlot *)slot_ptr)->punk, memory_order_acquire);
    if (!raw) {
        *out_hr = (int32_t)0x80131527u; // COR_E_INVALIDCOMOBJECT
        return NULL;
    }
    *out_hr = 0;
    return (void *)raw;
}

void *csxx_com_arg_punk(void *slot_ptr, int32_t *out_hr) {
    if (!slot_ptr) {
        *out_hr = 0;
        return NULL;
    }
    uintptr_t raw = atomic_load_explicit(&((CsxxComSlot *)slot_ptr)->punk, memory_order_acquire);
    if (!raw) {
        *out_hr = (int32_t)0x80131527u; // COR_E_INVALIDCOMOBJECT
        return NULL;
    }
    *out_hr = 0;
    return (void *)raw;
}

void *csxx_com_qi(void *slot_ptr, const uint8_t *iid, int32_t *out_hr) {
    if (!slot_ptr) {
        *out_hr = 0;
        return NULL;
    }
    uintptr_t raw = atomic_load_explicit(&((CsxxComSlot *)slot_ptr)->punk, memory_order_acquire);
    if (!raw) {
        *out_hr = (int32_t)0x80131527u; // COR_E_INVALIDCOMOBJECT
        return NULL;
    }
    CsxxIUnknown *unk = (CsxxIUnknown *)raw;
    void *out_punk = NULL;
    int32_t hr = unk->lpVtbl->QueryInterface(unk, iid, &out_punk);
    *out_hr = hr;
    if (hr < 0 || !out_punk) return NULL;
    return csxx_com_adopt(out_punk);
}

int32_t csxx_com_release_slot(void *slot_ptr, int32_t final_release) {
    if (!slot_ptr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null COM object in Marshal.ReleaseComObject");
        return 0;
    }
    uintptr_t raw = atomic_exchange_explicit(&((CsxxComSlot *)slot_ptr)->punk, 0u, memory_order_acq_rel);
    if (!raw) return 0;
    CsxxIUnknown *unk = (CsxxIUnknown *)raw;
    uint32_t rc = unk->lpVtbl->Release(unk);
    return final_release ? 0 : (int32_t)rc;
}

int64_t csxx_com_get_iunknown(void *slot_ptr, int32_t *out_hr) {
    if (!slot_ptr) {
        *out_hr = 0;
        runtime_fault(FAULT_NULL_ARGUMENT, "null COM object in Marshal.GetIUnknownForObject");
        return 0;
    }
    uintptr_t raw = atomic_load_explicit(&((CsxxComSlot *)slot_ptr)->punk, memory_order_acquire);
    if (!raw) {
        *out_hr = (int32_t)0x80131527u;
        return 0;
    }
    static const uint8_t iid_iunk[16] = {
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46
    };
    CsxxIUnknown *unk = (CsxxIUnknown *)raw;
    void *out_punk = NULL;
    int32_t hr = unk->lpVtbl->QueryInterface(unk, iid_iunk, &out_punk);
    *out_hr = hr;
    if (hr < 0 || !out_punk) return 0;
    return (int64_t)(uintptr_t)out_punk;
}

void *csxx_com_wrap_iunknown(int64_t raw_ptr, const uint8_t *iid, int32_t *out_hr) {
    if (!raw_ptr) {
        *out_hr = 0;
        runtime_fault(FAULT_NULL_ARGUMENT, "IntPtr.Zero in Marshal.GetObjectForIUnknown");
        return NULL;
    }
    CsxxIUnknown *unk = (CsxxIUnknown *)(uintptr_t)raw_ptr;
    void *out_punk = NULL;
    int32_t hr = unk->lpVtbl->QueryInterface(unk, iid, &out_punk);
    *out_hr = hr;
    if (hr < 0 || !out_punk) return NULL;
    return csxx_com_adopt(out_punk);
}

int32_t csxx_com_raw_addref(int64_t raw_ptr) {
    CsxxIUnknown *unk = (CsxxIUnknown *)(uintptr_t)raw_ptr;
    return (int32_t)unk->lpVtbl->AddRef(unk);
}

int32_t csxx_com_raw_release(int64_t raw_ptr) {
    CsxxIUnknown *unk = (CsxxIUnknown *)(uintptr_t)raw_ptr;
    return (int32_t)unk->lpVtbl->Release(unk);
}

int64_t csxx_com_raw_qi(int64_t raw_ptr, const uint8_t *iid, int32_t *out_hr) {
    CsxxIUnknown *unk = (CsxxIUnknown *)(uintptr_t)raw_ptr;
    void *out_punk = NULL;
    int32_t hr = unk->lpVtbl->QueryInterface(unk, iid, &out_punk);
    *out_hr = hr;
    if (hr < 0 || !out_punk) return 0;
    return (int64_t)(uintptr_t)out_punk;
}

static size_t csxx_utf8_to_utf16_step(const uint8_t *s, size_t rem, uint32_t *out_cp) {
    uint8_t b0 = s[0];
    if (b0 < 0x80u) {
        *out_cp = b0;
        return 1u;
    }
    if ((b0 & 0xE0u) == 0xC0u && rem >= 2u && (s[1] & 0xC0u) == 0x80u) {
        uint32_t cp = ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)(s[1] & 0x3Fu);
        if (cp >= 0x80u) {
            *out_cp = cp;
            return 2u;
        }
    } else if ((b0 & 0xF0u) == 0xE0u && rem >= 3u && (s[1] & 0xC0u) == 0x80u && (s[2] & 0xC0u) == 0x80u) {
        uint32_t cp = ((uint32_t)(b0 & 0x0Fu) << 12) | ((uint32_t)(s[1] & 0x3Fu) << 6) | (uint32_t)(s[2] & 0x3Fu);
        if (cp >= 0x800u && !(cp >= 0xD800u && cp <= 0xDFFFu)) {
            *out_cp = cp;
            return 3u;
        }
    } else if ((b0 & 0xF8u) == 0xF0u && rem >= 4u && (s[1] & 0xC0u) == 0x80u && (s[2] & 0xC0u) == 0x80u &&
               (s[3] & 0xC0u) == 0x80u) {
        uint32_t cp = ((uint32_t)(b0 & 0x07u) << 18) | ((uint32_t)(s[1] & 0x3Fu) << 12) |
                      ((uint32_t)(s[2] & 0x3Fu) << 6) | (uint32_t)(s[3] & 0x3Fu);
        if (cp >= 0x10000u && cp <= 0x10FFFFu) {
            *out_cp = cp;
            return 4u;
        }
    }
    *out_cp = 0xFFFDu;
    return 1u;
}

int64_t csxx_marshal_str_to_utf16(void *str_obj, int32_t is_bstr) {
    if (!str_obj) return 0;
    const CsxxComTextHeader *t = (const CsxxComTextHeader *)str_obj;
    const uint8_t *src = (const uint8_t *)t->data;
    size_t len = t->bytes > 0 ? (size_t)t->bytes : 0u;
    size_t u16_count = 0;
    size_t pos = 0;
    while (pos < len) {
        uint32_t cp = 0;
        pos += csxx_utf8_to_utf16_step(src + pos, len - pos, &cp);
        u16_count += (cp > 0xFFFFu) ? 2u : 1u;
    }
    uint16_t *dst = is_bstr
        ? csxx_bstr_alloc_units(u16_count)
        : (uint16_t *)csxx_cotaskmem_alloc_bytes((u16_count + 1u) * sizeof(uint16_t));
    pos = 0;
    size_t out = 0;
    while (pos < len) {
        uint32_t cp = 0;
        pos += csxx_utf8_to_utf16_step(src + pos, len - pos, &cp);
        if (cp <= 0xFFFFu) {
            dst[out++] = (uint16_t)cp;
        } else {
            uint32_t v = cp - 0x10000u;
            dst[out++] = (uint16_t)(0xD800u + (v >> 10));
            dst[out++] = (uint16_t)(0xDC00u + (v & 0x3FFu));
        }
    }
    dst[out] = 0;
    return (int64_t)(uintptr_t)dst;
}

char *csxx_utf16_to_utf8_malloc(int64_t raw_ptr, int32_t u16_len_arg, int32_t is_bstr, int64_t *out_utf8_len) {
    if (!raw_ptr) {
        *out_utf8_len = 0;
        return NULL;
    }
    const uint16_t *src = (const uint16_t *)(uintptr_t)raw_ptr;
    size_t u16_len = 0;
    if (u16_len_arg >= 0) {
        u16_len = (size_t)u16_len_arg;
    } else if (is_bstr) {
        u16_len = csxx_bstr_unit_len(src);
    } else {
        while (src[u16_len] != 0) ++u16_len;
    }
    size_t utf8_len = 0;
    for (size_t i = 0; i < u16_len; ++i) {
        uint32_t w1 = src[i];
        uint32_t cp = w1;
        if (w1 >= 0xD800u && w1 <= 0xDBFFu && i + 1u < u16_len) {
            uint32_t w2 = src[i + 1u];
            if (w2 >= 0xDC00u && w2 <= 0xDFFFu) {
                cp = 0x10000u + (((w1 - 0xD800u) << 10) | (w2 - 0xDC00u));
                ++i;
            } else {
                cp = 0xFFFDu;
            }
        } else if (w1 >= 0xD800u && w1 <= 0xDFFFu) {
            cp = 0xFFFDu;
        }
        if (cp < 0x80u) utf8_len += 1u;
        else if (cp < 0x800u) utf8_len += 2u;
        else if (cp < 0x10000u) utf8_len += 3u;
        else utf8_len += 4u;
    }
    char *buf = (char *)malloc(utf8_len + 1u);
    if (!buf) FAIL("out of memory decoding UTF-16 string");
    size_t out = 0;
    for (size_t i = 0; i < u16_len; ++i) {
        uint32_t w1 = src[i];
        uint32_t cp = w1;
        if (w1 >= 0xD800u && w1 <= 0xDBFFu && i + 1u < u16_len) {
            uint32_t w2 = src[i + 1u];
            if (w2 >= 0xDC00u && w2 <= 0xDFFFu) {
                cp = 0x10000u + (((w1 - 0xD800u) << 10) | (w2 - 0xDC00u));
                ++i;
            } else {
                cp = 0xFFFDu;
            }
        } else if (w1 >= 0xD800u && w1 <= 0xDFFFu) {
            cp = 0xFFFDu;
        }
        if (cp < 0x80u) {
            buf[out++] = (char)cp;
        } else if (cp < 0x800u) {
            buf[out++] = (char)(0xC0u | (cp >> 6));
            buf[out++] = (char)(0x80u | (cp & 0x3Fu));
        } else if (cp < 0x10000u) {
            buf[out++] = (char)(0xE0u | (cp >> 12));
            buf[out++] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
            buf[out++] = (char)(0x80u | (cp & 0x3Fu));
        } else {
            buf[out++] = (char)(0xF0u | (cp >> 18));
            buf[out++] = (char)(0x80u | ((cp >> 12) & 0x3Fu));
            buf[out++] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
            buf[out++] = (char)(0x80u | (cp & 0x3Fu));
        }
    }
    buf[out] = '\0';
    *out_utf8_len = (int64_t)out;
    return buf;
}

#ifndef CSXX_FREESTANDING
void *csxx_marshal_utf16_to_str(int64_t raw_ptr, int32_t u16_len, int32_t is_bstr) {
    if (!raw_ptr) {
        if (u16_len == 0) return csxx_string("", 0);
        return NULL;
    }
    int64_t utf8_len = 0;
    char *utf8 = csxx_utf16_to_utf8_malloc(raw_ptr, u16_len, is_bstr, &utf8_len);
    if (!utf8) return csxx_string("", 0);
    void *str = csxx_string(utf8, utf8_len);
    free(utf8);
    return str;
}
#endif
