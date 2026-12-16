#define _POSIX_C_SOURCE 200809L
#include <csxx.h>
#include <time.h>

int64_t MonotonicNs(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) return -1;
    return (int64_t)now.tv_sec * INT64_C(1000000000) + now.tv_nsec;
}
