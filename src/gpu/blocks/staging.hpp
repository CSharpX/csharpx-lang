// Staged global buffers. T is the raw storage type. The indexed address
// has already been evaluated once using the original CSharpX expression.
template<class T, int Capacity> struct CsxxBlockReader {
    volatile __gm__ T* base;
    AscendC::GlobalTensor<T> memory;
    AscendC::LocalTensor<T> page;
    int size, begin, end;
    __aicore__ inline void Init(volatile __gm__ T* ptr, int n, AscendC::LocalTensor<T> buffer) {
        base = ptr;
        if (n) memory.SetGlobalBuffer(const_cast<__gm__ T*>(ptr), n);
        page = buffer;
        size = n;
        begin = end = 0;
    }
    __aicore__ inline T Read(volatile __gm__ T* ptr) {
        const int64_t offset = ptr - base;
        if (offset < 0 || offset >= size) return T(0);
        const int i = int(offset);
        if (i < begin || i >= end) {
            begin = (i / Capacity) * Capacity;
            const int count = size - begin < Capacity ? size - begin : Capacity;
            end = begin + count;
            const AscendC::DataCopyExtParams range{1, uint32_t(count * sizeof(T)), 0, 0, 0};
            const AscendC::DataCopyPadExtParams<T> pad{false, 0, 0, 0};
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::DataCopyPad(page, memory[begin], range, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
        }
        return page.GetValue(i - begin);
    }
};

template<class T, int Capacity> struct CsxxBlockWriter {
    volatile __gm__ T* base;
    AscendC::GlobalTensor<T> memory;
    AscendC::LocalTensor<T> page;
    int size, begin, used;
    __aicore__ inline void Init(volatile __gm__ T* ptr, int n, AscendC::LocalTensor<T> buffer) {
        base = ptr;
        if (n) memory.SetGlobalBuffer(const_cast<__gm__ T*>(ptr), n);
        page = buffer;
        size = n;
        begin = used = 0;
    }
    __aicore__ inline void Flush() {
        if (used) {
            const AscendC::DataCopyExtParams range{1, uint32_t(used * sizeof(T)), 0, 0, 0};
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::DataCopyPad(memory[begin], page, range);
            AscendC::PipeBarrier<PIPE_ALL>();
            used = 0;
        }
    }
    __aicore__ inline T Write(volatile __gm__ T* ptr, T value) {
        const int64_t offset = ptr - base;
        if (offset < 0 || offset >= size) return value;
        const int i = int(offset);
        if (used == Capacity || begin + used != i) Flush();
        if (!used) begin = i;
        page.SetValue(used, value);
        ++used;
        return value;
    }
};

// Split the existing per-buffer budget for interleaved streams. A hit
// keeps both pages resident. Only misses evict the least recent page.
template<class T, int Capacity> struct CsxxBlockWindowReader {
    CsxxBlockReader<T, Capacity / 2> first, second;
    bool firstRecent;
    __aicore__ inline void Init(volatile __gm__ T* ptr, int n, AscendC::LocalTensor<T> buffer) {
        first.Init(ptr, n, buffer);
        second.Init(ptr, n, buffer[Capacity / 2]);
        firstRecent = false;
    }
    __aicore__ inline T Read(volatile __gm__ T* ptr) {
        const int64_t i = ptr - first.base;
        if (i < 0 || i >= first.size) return T(0);
        const bool hit1 = i >= first.begin && i < first.end;
        const bool hit2 = i >= second.begin && i < second.end;
        firstRecent = hit1 || (!hit2 && !firstRecent);
        if (firstRecent) return first.Read(ptr);
        return second.Read(ptr);
    }
};

// Keep two exact contiguous runs. An overwrite must update its current
// run even if the other run ends there, or flush order could undo it.
template<class T, int Capacity> struct CsxxBlockWindowWriter {
    CsxxBlockWriter<T, Capacity / 2> first, second;
    bool firstRecent;
    __aicore__ inline void Init(volatile __gm__ T* ptr, int n, AscendC::LocalTensor<T> buffer) {
        first.Init(ptr, n, buffer);
        second.Init(ptr, n, buffer[Capacity / 2]);
        firstRecent = false;
    }
    __aicore__ inline void Flush() {
        first.Flush();
        second.Flush();
    }
    __aicore__ inline T Write(volatile __gm__ T* ptr, T value) {
        const int64_t i = ptr - first.base;
        if (i < 0 || i >= first.size) return value;
        const int a = int(i) - first.begin, b = int(i) - second.begin;
        if (a >= 0 && a < first.used) {
            first.page.SetValue(a, value);
            firstRecent = true;
            return value;
        }
        if (b >= 0 && b < second.used) {
            second.page.SetValue(b, value);
            firstRecent = false;
            return value;
        }
        // Write also flushes a full run before starting its next segment.
        const bool extend1 = first.used && a == first.used;
        const bool extend2 = second.used && b == second.used;
        firstRecent = extend1 || (!extend2 && !firstRecent);
        if (firstRecent) return first.Write(ptr, value);
        return second.Write(ptr, value);
    }
};

// A block owns every element it mutates until kernel completion. Cache
// incoming reads but write *only* the exact runs of touched elements.
// Neighboring elements in the same read page may belong to other cores.
template<class T, int Reads, int Writes> struct CsxxBlockUpdate {
    CsxxBlockReader<T, Reads> reader;
    CsxxBlockWriter<T, Writes> writer;
    __aicore__ inline void Init(volatile __gm__ T* ptr, int n, AscendC::LocalTensor<T> buffer) {
        reader.Init(ptr, n, buffer);
        writer.Init(ptr, n, buffer[Reads]);
    }
    __aicore__ inline void Flush() { writer.Flush(); }
    __aicore__ inline T Read(volatile __gm__ T* ptr) {
        const int64_t offset = ptr - reader.base;
        if (offset < 0 || offset >= reader.size) return T(0);
        const int i = int(offset);
        if (i >= writer.begin && i - writer.begin < writer.used)
            return writer.page.GetValue(i - writer.begin);
        // A miss may bring a pending store into the new page.
        if (i < reader.begin || i >= reader.end) writer.Flush();
        return reader.Read(ptr);
    }
    __aicore__ inline T Write(volatile __gm__ T* ptr, T value) {
        const int64_t offset = ptr - reader.base;
        if (offset >= reader.begin && offset < reader.end)
            reader.page.SetValue(int(offset) - reader.begin, value);
        return writer.Write(ptr, value);
    }
};
