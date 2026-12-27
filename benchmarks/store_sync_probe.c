// Included only by the opt-in writer diagnostic. Install once before opening
// any database, keep the platform VFS and all original durability flags.
#include <limits.h>
#include <stddef.h>
#include <string.h>
#ifndef _WIN32
#include <sqlite3.h>
#else
#include <windows.h>
// winsqlite3 ships without a header in LLVM-MinGW. Public SQLite v3 ABI
// (https://sqlite.org/c3ref/vfs.html and /c3ref/io_methods.html). Opaque
// function slots are copied verbatim and never called by the probe.
typedef struct sqlite3_vfs sqlite3_vfs;
typedef struct sqlite3_file sqlite3_file;
typedef void (*OpaqueMethod)(void);
typedef int64_t sqlite3_int64;
typedef struct {
    int iVersion;
    int (*xClose)(sqlite3_file *);
    OpaqueMethod xRead;
    int (*xWrite)(sqlite3_file *, const void *, int, sqlite3_int64);
    int (*xTruncate)(sqlite3_file *, sqlite3_int64);
    int (*xSync)(sqlite3_file *, int);
    OpaqueMethod size_lock_unlock_reserved_control_sector_characteristics[7];
    OpaqueMethod xShmMap, xShmLock, xShmBarrier, xShmUnmap;
    OpaqueMethod xFetch, xUnfetch;
} sqlite3_io_methods;
struct sqlite3_file { const sqlite3_io_methods *pMethods; };
struct sqlite3_vfs {
    int iVersion, szOsFile, mxPathname;
    sqlite3_vfs *pNext;
    const char *zName;
    void *pAppData;
    int (*xOpen)(sqlite3_vfs *, const char *, sqlite3_file *, int, int *);
    OpaqueMethod xDelete, xAccess, xFullPathname, xDlOpen, xDlError, xDlSym, xDlClose;
    OpaqueMethod xRandomness, xSleep, xCurrentTime, xGetLastError, xCurrentTimeInt64;
    OpaqueMethod xSetSystemCall, xGetSystemCall, xNextSystemCall;
};
enum { SQLITE_OPEN_MAIN_DB = 0x100, SQLITE_OPEN_WAL = 0x80000 };
static sqlite3_vfs *(*sqlite3_vfs_find)(const char *);
static int (*sqlite3_vfs_register)(sqlite3_vfs *, int);
#endif

extern int64_t csxx_timestamp(void);
static sqlite3_vfs probe_vfs, *platform_vfs;
typedef struct {
    sqlite3_io_methods methods;
    const sqlite3_io_methods *original;
    int sync_column;
} FileTrace;

// SQLite provides szOsFile bytes for each file. Append the private method
// table after the platform object so all native file pointers remain valid.
static size_t trace_offset;
static FileTrace *file_trace(sqlite3_file *file) {
    return (FileTrace *)((unsigned char *)file + trace_offset);
}

enum { IO_FIRST, IO_LAST, IO_WAL = 2, IO_DATABASE = 4, IO_OTHER = 6, IO_WRITE = 8, IO_ERRORS = 10, IO_WIDTH };
static int64_t storage[MAX_WRITES][IO_WIDTH];
static int64_t storage_count;
// The writer can migrate between commits, never within the synchronous call.
static _Thread_local int64_t *active_commit;

static void record_io(int column, int64_t start, int result) {
    int64_t end = csxx_timestamp();
    if (!active_commit[IO_FIRST]) active_commit[IO_FIRST] = start;
    active_commit[IO_LAST] = end;
    active_commit[column]++;
    active_commit[column + 1] += end - start;
    active_commit[IO_ERRORS] += result != 0;
}

static int traced_sync(sqlite3_file *file, int flags) {
    FileTrace *trace = file_trace(file);
    if (!active_commit) return trace->original->xSync(file, flags);
    int64_t start = csxx_timestamp();
    int result = trace->original->xSync(file, flags);
    record_io(trace->sync_column, start, result);
    return result;
}

static int traced_write(sqlite3_file *file, const void *data, int size, sqlite3_int64 offset) {
    FileTrace *trace = file_trace(file);
    if (!active_commit) return trace->original->xWrite(file, data, size, offset);
    int64_t start = csxx_timestamp();
    int result = trace->original->xWrite(file, data, size, offset);
    record_io(IO_WRITE, start, result);
    return result;
}

static int traced_close(sqlite3_file *file) {
    file->pMethods = file_trace(file)->original;
    return file->pMethods->xClose(file);
}

static int traced_open(sqlite3_vfs *vfs, const char *name, sqlite3_file *file, int flags, int *out) {
    (void)vfs;
    int result = platform_vfs->xOpen(platform_vfs, name, file, flags, out);
    if (result != 0) return result;
    const sqlite3_io_methods *original = file->pMethods;
    // A nonzero xOpen with non-null pMethods lets SQLite close the file.
    if (original->iVersion < 1 || original->iVersion > 3) return 1;
    FileTrace *trace = file_trace(file);
    trace->original = original;
    trace->sync_column = flags & SQLITE_OPEN_WAL ? IO_WAL : flags & SQLITE_OPEN_MAIN_DB ? IO_DATABASE : IO_OTHER;
    size_t size = original->iVersion == 1 ? offsetof(sqlite3_io_methods, xShmMap)
                : original->iVersion == 2 ? offsetof(sqlite3_io_methods, xFetch)
                                          : sizeof(trace->methods);
    memcpy(&trace->methods, original, size);
    trace->methods.xClose = traced_close;
    trace->methods.xSync = traced_sync;
    trace->methods.xWrite = traced_write;
    file->pMethods = &trace->methods;
    return 0;
}

static int32_t storage_unavailable(const char *reason) {
    fprintf(stderr, "SQLite storage probe unavailable (%s)\n", reason);
    return 1;
}

int32_t StorageStart(void) {
#ifdef _WIN32
    HMODULE dll = LoadLibraryExW(L"winsqlite3.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!dll) return storage_unavailable("system winsqlite3.dll");
    FARPROC find = GetProcAddress(dll, "sqlite3_vfs_find");
    FARPROC reg = GetProcAddress(dll, "sqlite3_vfs_register");
    if (!find || !reg) return storage_unavailable("missing winsqlite3 VFS exports");
    memcpy(&sqlite3_vfs_find, &find, sizeof find);
    memcpy(&sqlite3_vfs_register, &reg, sizeof reg);
#endif
    platform_vfs = sqlite3_vfs_find(NULL);
    if (!platform_vfs || platform_vfs->iVersion != 3 || platform_vfs->szOsFile <= 0)
        return storage_unavailable("requires default VFS version 3");
    size_t align = _Alignof(FileTrace);
    trace_offset = ((size_t)platform_vfs->szOsFile + align - 1) / align * align;
    if (trace_offset + sizeof(FileTrace) > INT_MAX) return 1;
    probe_vfs = *platform_vfs;
    probe_vfs.zName = "csxx-writer-diagnostic";
    probe_vfs.pNext = NULL;
    probe_vfs.szOsFile = (int)(trace_offset + sizeof(FileTrace));
    probe_vfs.xOpen = traced_open;
    if (sqlite3_vfs_register(&probe_vfs, 1) != 0)
        return storage_unavailable("VFS registration failed");
    return 0;
}

void StorageBegin(void) {
    if (storage_count < MAX_WRITES) active_commit = storage[storage_count++];
}

void StorageEnd(void) {
    active_commit = NULL;
}

static FILE *open_probe_output(const char *path) {
#ifdef _MSC_VER
    FILE *file = NULL;
    if (fopen_s(&file, path, "wb") != 0) return NULL;
    return file;
#else
    return fopen(path, "wb");
#endif
}

int32_t StorageFinish(void) {
    if (storage_count != batch_count) return 1;
    FILE *file = open_probe_output("storage-probe.bin");
    if (!file) return 1;
    size_t count = (size_t)storage_count;
    int ok = fwrite(storage, sizeof storage[0], count, file) == count;
    return fclose(file) != 0 || !ok;
}
