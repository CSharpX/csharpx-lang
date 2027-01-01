// Unobserved atomic updates use one 4-byte VECOUT -> GM transfer. The
// 32-byte aligned UB slot is private to this physical core. Do not round
// the GM range up to a cache line or overwrite neighboring words.
template<int Op, class T>
__aicore__ inline void csxx_dma_update(volatile __gm__ T* dst, T value, const GpuLane& lane) {
    AscendC::GlobalTensor<T> target;
    target.SetGlobalBuffer(const_cast<__gm__ T*>(dst), 1);
    auto slot = lane.updates->Get<T>();
    slot.SetValue(0, value);
    AscendC::PipeBarrier<PIPE_ALL>();
    const AscendC::DataCopyExtParams range{1, 4, 0, 0, 0};
    if constexpr (Op == 0) AscendC::SetAtomicAdd<T>();
    if constexpr (Op == 1) AscendC::SetAtomicMin<T>();
    if constexpr (Op == 2) AscendC::SetAtomicMax<T>();
    AscendC::DataCopyPad(target, slot, range);
    AscendC::SetAtomicNone();
    AscendC::PipeBarrier<PIPE_ALL>();
}

// A private CSharpX method can have both exclusive and concurrent callers.
// Specialize the mode through the helper chain. The exclusive form keeps
// scalar updates coherent with ordinary accesses and private pointers.
#define CSXX_AIV_WRITE(name, T, mode, amount) \
    template<bool Dma, class P> __aicore__ inline void csxx_write_##name(P address, T value, const GpuLane& lane) { \
        if constexpr (Dma) csxx_dma_update<mode, T>(address, (amount), lane); \
        else (void)csxx_grid_##name(address, value); \
    }
CSXX_AIV_WRITE(add_int, int32_t, 0, value)
CSXX_AIV_WRITE(add_float, float, 0, value)
CSXX_AIV_WRITE(sub_int, int32_t, 0, int32_t(0u - uint32_t(value)))
CSXX_AIV_WRITE(min_int, int32_t, 1, value)
CSXX_AIV_WRITE(max_int, int32_t, 2, value)
#undef CSXX_AIV_WRITE
