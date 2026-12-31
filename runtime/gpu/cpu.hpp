// C++17 reference executor embedded in each generated CPU translation unit.
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <mutex>
#include <new>
#include <type_traits>
#include <thread>
#include <vector>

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

struct Barrier {
    explicit Barrier(int lanes) : lanes(lanes) {}
    const int lanes;
    std::mutex mutex;
    std::condition_variable changed;
    unsigned generation = 0;
    int waiting = 0;
    int vote_kind = 0;
    int votes = 0;
    int completed = 0;
    bool exited = false;
    bool cancelled = false;

    int wait(int kind = 0, bool predicate = false) {
        std::unique_lock lock(mutex);
        if (exited) throw Diverged{};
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
        exited = true;
        if (failed || waiting) {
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
