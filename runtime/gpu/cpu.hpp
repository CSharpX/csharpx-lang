// C++17 reference executor embedded in each generated CPU translation unit.
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <new>
#include <type_traits>
#include <thread>
#include <vector>

// Keep function-pointer calls in the native ABI. A callback can only touch
// its user data here. Stream validation and graph ordering live in CSharpX.
extern "C" int gpu_invoke_callback(void* stream, void (*fn)(void*, int, void*), void* data) {
    fn(stream, 0, data);
    return 0;
}

struct dim3 {
    int x, y, z;
    constexpr dim3(int x = 1, int y = 1, int z = 1) : x(x), y(y), z(z) {}
};
inline thread_local dim3 threadIdx, blockIdx, blockDim, gridDim;

namespace csxx_cpu {
// Shared-memory declarations become static arrays. Only one block from one
// launch may use them at a time, even across different kernel instantiations.
inline std::mutex launches;
inline std::mutex atomics;

struct Diverged {};

inline int lane_index() {
    return threadIdx.x + blockDim.x * (threadIdx.y + blockDim.y * threadIdx.z);
}

// 0..4 are vote/barrier operations, 5..8 are shuffles. Distinguish
// incompatible match widths and signed reductions even on the same mask.
enum WarpKind {
    Match32 = 9, Match64, MatchAll32, MatchAll64,
    AddI, AddU, MinI, MinU, MaxI, MaxU, And, Or, Xor
};

inline uint32_t combine(int kind, uint32_t a, uint32_t b) {
    switch (kind) {
        case AddI: case AddU: return a + b;
        case MinI: return (a ^ 0x80000000u) < (b ^ 0x80000000u) ? a : b;
        case MinU: return a < b ? a : b;
        case MaxI: return (a ^ 0x80000000u) > (b ^ 0x80000000u) ? a : b;
        case MaxU: return a > b ? a : b;
        case And: return a & b;
        case Or: return a | b;
        case Xor: return a ^ b;
        default: throw Diverged{};
    }
}

struct WarpSlot {
    uint32_t mask = 0;
    int kind = 0;
    uint64_t bits = 0;
    uint64_t result = 0;
    unsigned source = 0;
};

struct Barrier {
    explicit Barrier(int lanes) : lanes(lanes), slots(lanes) {}
    const int lanes;
    std::mutex mutex;
    std::condition_variable changed;
    unsigned generation = 0;
    int waiting = 0;
    int vote_kind = 0;
    int votes = 0;
    int completed = 0;
    int finished = 0;
    int parked = 0;
    bool cancelled = false;
    std::vector<WarpSlot> slots;

    // All threads hold the same mutex while publishing values and taking
    // snapshots. A new collective may begin before peers consume the old one.
    uint64_t exchange(uint32_t mask, int kind, uint64_t bits, unsigned source) {
        std::unique_lock lock(mutex);
        const int index = lane_index();
        const int start = index & ~31;
        const int width = lanes - start < 32 ? lanes - start : 32;
        mask &= 0xffffffffu >> (32 - width);
        if (cancelled || !(mask & (1u << (index & 31)))) throw Diverged{};
        const bool shuffle = kind >= 5 && kind < Match32;
        if (shuffle && (source >= 32 || !(mask & (1u << source)))) throw Diverged{};
        auto& self = slots[index];
        self = {mask, kind, bits, 0, source};
        ++parked;
        bool complete = true;
        uint32_t ballot = 0;
        for (int i = 0; i < width; ++i) {
            if (!(mask & (1u << i))) continue;
            auto& peer = slots[start + i];
            if (peer.mask != mask || peer.kind != kind) { complete = false; break; }
            if (peer.bits) ballot |= 1u << i;
        }
        if (complete) {
            uint32_t reduced = 0;
            if (kind >= AddI) {
                bool first = true;
                for (int i = 0; i < width; ++i) {
                    if (!(mask & (1u << i))) continue;
                    uint32_t value = uint32_t(slots[start + i].bits);
                    reduced = first ? value : combine(kind, reduced, value);
                    first = false;
                }
            }
            for (int i = 0; i < width; ++i) {
                if (!(mask & (1u << i))) continue;
                auto& peer = slots[start + i];
                if (kind >= AddI) peer.result = reduced;
                else if (kind >= Match32) {
                    uint32_t equal = 0;
                    for (int j = 0; j < width; ++j)
                        if ((mask & (1u << j)) && slots[start + j].bits == peer.bits)
                            equal |= 1u << j;
                    peer.result = kind >= MatchAll32 && equal != mask ? 0 : equal;
                }
                else if (shuffle) peer.result = slots[start + peer.source].bits;
                else if (kind == 2) peer.result = ballot == mask;
                else if (kind == 3) peer.result = ballot != 0;
                else peer.result = ballot;
                peer.mask = 0;
                --parked;
            }
            changed.notify_all();
        } else {
            if (parked + waiting + finished == lanes) throw Diverged{};
            changed.wait(lock, [&] { return !self.mask || cancelled; });
            if (cancelled) throw Diverged{};
        }
        return self.result;
    }

    int wait(int kind = 0, bool predicate = false) {
        std::unique_lock lock(mutex);
        if (finished || cancelled) throw Diverged{};
        if (!waiting) vote_kind = kind;
        if (kind != vote_kind) throw Diverged{};
        unsigned current = generation;
        votes += predicate;
        if (++waiting == lanes) {
            completed = kind == 2 ? votes == lanes : (kind == 3 ? votes != 0 : votes);
            votes = 0;
            waiting = 0;
            ++generation;
            changed.notify_all();
        } else {
            if (waiting + parked == lanes) throw Diverged{};
            changed.wait(lock, [&] { return generation != current || cancelled; });
            if (cancelled) throw Diverged{};
        }
        // The next generation cannot complete until this lane returns.
        return completed;
    }

    // A lane can exit normally after a completed barrier, even if peers are
    // still waking up. A pending or future barrier can no longer complete.
    void finish(bool failed) {
        std::lock_guard lock(mutex);
        ++finished;
        if (failed || waiting || (parked && finished + parked == lanes)) {
            cancelled = true;
            changed.notify_all();
        }
    }
};

inline thread_local Barrier* active = nullptr;

template<class F>
int concurrent_block(int lanes, F run) {
    Barrier barrier(lanes);
    std::vector<std::thread> workers;
    workers.reserve(lanes);
    try {
        for (int lane = 0; lane < lanes; ++lane) {
            workers.emplace_back([&, lane] {
                active = &barrier;
                try {
                    run(lane);
                    barrier.finish(false);
                } catch (...) {
                    barrier.finish(true);
                }
                active = nullptr;
            });
        }
    } catch (...) {
        // Wake existing workers before joining when a thread cannot start.
        barrier.finish(true);
        for (auto& worker : workers) worker.join();
        return 701;
    }
    for (auto& worker : workers) worker.join();
    return barrier.cancelled ? 719 : 0;
}
} // namespace csxx_cpu

inline void __syncthreads() {
    if (!csxx_cpu::active) throw csxx_cpu::Diverged{};
    csxx_cpu::active->wait();
}

inline int csxx_block_vote(int predicate, int kind) {
    if (!csxx_cpu::active) throw csxx_cpu::Diverged{};
    return csxx_cpu::active->wait(kind, predicate != 0);
}
inline int __syncthreads_count(int p) { return csxx_block_vote(p, 1); }
inline int __syncthreads_and(int p) { return csxx_block_vote(p, 2); }
inline int __syncthreads_or(int p) { return csxx_block_vote(p, 3); }

namespace csxx_cpu {
inline uint64_t warp(uint32_t mask, int kind, uint64_t bits, unsigned source = 0) {
    if (!active) throw Diverged{};
    return active->exchange(mask, kind, bits, source);
}

template<class T>
T shuffle(uint32_t mask, T value, uint32_t selector, unsigned width, int mode) {
    static_assert(sizeof(T) == 4 || sizeof(T) == 8);
    if (!width || width > 32 || (width & (width - 1))) throw Diverged{};
    const unsigned lane = lane_index() & 31;
    const unsigned offset = lane & (width - 1);
    const unsigned base = lane - offset;
    unsigned source = lane;
    if (mode == 0) source = base + (selector & (width - 1));
    if (mode == 1 && selector <= offset) source -= selector;
    if (mode == 2 && selector < width - offset) source += selector;
    if (mode == 3 && (lane ^ selector) < base + width) source ^= selector;
    uint64_t bits = 0;
    std::memcpy(&bits, &value, sizeof(value));
    bits = warp(mask, 5 + mode, bits, source);
    std::memcpy(&value, &bits, sizeof(value));
    return value;
}
} // namespace csxx_cpu

template<class T> uint32_t csxx_warp_match_any_sync(uint32_t mask, T value) {
    static_assert(sizeof(T) == 4 || sizeof(T) == 8);
    uint64_t bits = 0;
    std::memcpy(&bits, &value, sizeof(value));
    return uint32_t(csxx_cpu::warp(mask, sizeof(T) == 4 ? csxx_cpu::Match32 : csxx_cpu::Match64, bits));
}
template<class T> uint32_t csxx_warp_match_all_sync(uint32_t mask, T value, int32_t* pred) {
    static_assert(sizeof(T) == 4 || sizeof(T) == 8);
    if (!pred) throw csxx_cpu::Diverged{};
    uint64_t bits = 0;
    std::memcpy(&bits, &value, sizeof(value));
    uint32_t matched = uint32_t(csxx_cpu::warp(mask, sizeof(T) == 4 ? csxx_cpu::MatchAll32 : csxx_cpu::MatchAll64, bits));
    *pred = matched != 0;
    return matched;
}
#define CSXX_CPU_REDUCE(name, type, kind) \
    inline type csxx_warp_reduce_##name##_sync(uint32_t mask, type value) { \
        auto bits = uint32_t(csxx_cpu::warp(mask, csxx_cpu::kind, uint32_t(value))); \
        std::memcpy(&value, &bits, sizeof(value)); \
        return value; \
    }
CSXX_CPU_REDUCE(add, int32_t, AddI)
CSXX_CPU_REDUCE(add, uint32_t, AddU)
CSXX_CPU_REDUCE(min, int32_t, MinI)
CSXX_CPU_REDUCE(min, uint32_t, MinU)
CSXX_CPU_REDUCE(max, int32_t, MaxI)
CSXX_CPU_REDUCE(max, uint32_t, MaxU)
CSXX_CPU_REDUCE(and, uint32_t, And)
CSXX_CPU_REDUCE(or, uint32_t, Or)
CSXX_CPU_REDUCE(xor, uint32_t, Xor)
#undef CSXX_CPU_REDUCE

inline uint32_t __activemask() { return uint32_t(csxx_cpu::warp(0xffffffffu, 0, 1)); }
inline uint32_t __ballot_sync(uint32_t mask, int p) { return uint32_t(csxx_cpu::warp(mask, 1, p != 0)); }
inline int __all_sync(uint32_t mask, int p) { return int(csxx_cpu::warp(mask, 2, p != 0)); }
inline int __any_sync(uint32_t mask, int p) { return int(csxx_cpu::warp(mask, 3, p != 0)); }
inline void __syncwarp(uint32_t mask = 0xffffffffu) { csxx_cpu::warp(mask, 4, 0); }
template<class T> T __shfl_sync(uint32_t mask, T v, int src, int width = 32) {
    return csxx_cpu::shuffle(mask, v, src, width, 0);
}
template<class T> T __shfl_up_sync(uint32_t mask, T v, uint32_t delta, int width = 32) {
    return csxx_cpu::shuffle(mask, v, delta, width, 1);
}
template<class T> T __shfl_down_sync(uint32_t mask, T v, uint32_t delta, int width = 32) {
    return csxx_cpu::shuffle(mask, v, delta, width, 2);
}
template<class T> T __shfl_xor_sync(uint32_t mask, T v, int sel, int width = 32) {
    return csxx_cpu::shuffle(mask, v, sel, width, 3);
}

inline void __threadfence() { std::atomic_thread_fence(std::memory_order_seq_cst); }
inline void __threadfence_block() { __threadfence(); }
inline float rsqrtf(float value) { return 1.0f / sqrtf(value); }

namespace csxx_cpu {
template<class T, class F>
T update(T* address, F replace) {
    std::lock_guard lock(atomics);
    T old = *address;
    *address = replace(old);
    return old;
}
} // namespace csxx_cpu

template<class T>
T atomicAdd(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) {
        if constexpr (std::is_same_v<T, int32_t>) {
            return static_cast<int32_t>(static_cast<uint32_t>(x) + static_cast<uint32_t>(value));
        } else {
            return x + value;
        }
    });
}
template<class T>
T atomicSub(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) {
        return static_cast<T>(static_cast<uint32_t>(x) - static_cast<uint32_t>(value));
    });
}
template<class T>
T atomicExch(T* address, T value) {
    return csxx_cpu::update(address, [=](T) { return value; });
}
template<class T>
T atomicCAS(T* address, T compare, T value) {
    return csxx_cpu::update(address, [=](T x) { return x == compare ? value : x; });
}
template<class T>
T atomicMin(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) { return x < value ? x : value; });
}
template<class T>
T atomicMax(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) { return x > value ? x : value; });
}
template<class T>
T atomicAnd(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) { return x & value; });
}
template<class T>
T atomicOr(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) { return x | value; });
}
template<class T>
T atomicXor(T* address, T value) {
    return csxx_cpu::update(address, [=](T x) { return x ^ value; });
}
inline uint32_t atomicInc(uint32_t* address, uint32_t limit) {
    return csxx_cpu::update(address, [=](uint32_t x) { return x >= limit ? 0u : x + 1u; });
}
inline uint32_t atomicDec(uint32_t* address, uint32_t limit) {
    return csxx_cpu::update(address, [=](uint32_t x) {
        return x == 0 || x > limit ? limit : x - 1u;
    });
}

template<class F>
int gpu_launch(dim3 grid, dim3 block, bool uses_barrier, F kernel) noexcept {
    if (grid.x <= 0 || grid.y <= 0 || grid.z <= 0 ||
        block.x <= 0 || block.y <= 0 || block.z <= 0 ||
        block.z > 64 || block.x > 1024 / block.y / block.z) return 9;
    try {
        std::lock_guard lock(csxx_cpu::launches);
        int lanes = block.x * block.y * block.z;
        for (int z = 0; z < grid.z; ++z)
        for (int y = 0; y < grid.y; ++y)
        for (int x = 0; x < grid.x; ++x) {
            auto run = [&](int lane) {
                gridDim = grid;
                blockDim = block;
                blockIdx = dim3(x, y, z);
                threadIdx = dim3(lane % block.x, lane / block.x % block.y, lane / block.x / block.y);
                kernel();
            };
            if (uses_barrier) {
                int status = csxx_cpu::concurrent_block(lanes, run);
                if (status) return status;
            } else {
                for (int lane = 0; lane < lanes; ++lane) run(lane);
            }
        }
        return 0;
    } catch (const std::bad_alloc&) {
        return 701;
    } catch (...) {
        return 719;
    }
}
