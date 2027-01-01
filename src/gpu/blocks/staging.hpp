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
