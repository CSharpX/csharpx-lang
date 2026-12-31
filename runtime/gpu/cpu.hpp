// C++17 reference executor embedded in each generated CPU translation unit.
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
    bool exited = false;
    bool cancelled = false;

    void wait() {
        std::unique_lock lock(mutex);
        if (exited) throw Diverged{};
        unsigned current = generation;
        if (++waiting == lanes) {
            waiting = 0;
            ++generation;
            changed.notify_all();
        } else {
            changed.wait(lock, [&] { return generation != current || cancelled; });
            if (cancelled) throw Diverged{};
        }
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

template<class T>
T atomicAdd(T* address, T value) {
    std::lock_guard lock(csxx_cpu::atomics);
    T old = *address;
    if constexpr (std::is_same_v<T, int>) {
        *address = static_cast<int>(static_cast<unsigned>(old) + static_cast<unsigned>(value));
    } else {
        *address = old + value;
    }
    return old;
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
