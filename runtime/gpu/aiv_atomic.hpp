// Only emitted for one serial AIV and targets declared exclusive to this
// launch. The pointer template preserves private and volatile GM spaces.
// Each logical lane observes the old value before the next lane runs.
#define CSXX_GRID_UPDATE(name, T, expr) \
    template<class P> __aicore__ inline T csxx_grid_##name(P address, T value) { \
        T old = *address; *address = (expr); return old; \
    }
CSXX_GRID_UPDATE(add_int, int32_t, int32_t(uint32_t(old) + uint32_t(value)))
CSXX_GRID_UPDATE(add_uint, uint32_t, old + value)
CSXX_GRID_UPDATE(add_float, float, old + value)
CSXX_GRID_UPDATE(sub_int, int32_t, int32_t(uint32_t(old) - uint32_t(value)))
CSXX_GRID_UPDATE(sub_uint, uint32_t, old - value)
CSXX_GRID_UPDATE(exch_int, int32_t, value)
CSXX_GRID_UPDATE(exch_uint, uint32_t, value)
CSXX_GRID_UPDATE(exch_float, float, value)
CSXX_GRID_UPDATE(min_int, int32_t, old < value ? old : value)
CSXX_GRID_UPDATE(min_uint, uint32_t, old < value ? old : value)
CSXX_GRID_UPDATE(max_int, int32_t, old > value ? old : value)
CSXX_GRID_UPDATE(max_uint, uint32_t, old > value ? old : value)
CSXX_GRID_UPDATE(inc_uint, uint32_t, old >= value ? 0u : old + 1u)
CSXX_GRID_UPDATE(dec_uint, uint32_t, old == 0u || old > value ? value : old - 1u)
CSXX_GRID_UPDATE(and_int, int32_t, old & value)
CSXX_GRID_UPDATE(and_uint, uint32_t, old & value)
CSXX_GRID_UPDATE(or_int, int32_t, old | value)
CSXX_GRID_UPDATE(or_uint, uint32_t, old | value)
CSXX_GRID_UPDATE(xor_int, int32_t, old ^ value)
CSXX_GRID_UPDATE(xor_uint, uint32_t, old ^ value)
#undef CSXX_GRID_UPDATE

template<class P> __aicore__ inline int32_t csxx_grid_cas_int(P address, int32_t compare, int32_t value) {
    int32_t old = *address;
    if (old == compare) *address = value;
    return old;
}
template<class P> __aicore__ inline uint32_t csxx_grid_cas_uint(P address, uint32_t compare, uint32_t value) {
    uint32_t old = *address;
    if (old == compare) *address = value;
    return old;
}
