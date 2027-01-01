#include <stdint.h>
int invoke(int (*fn)(int), int x) { return fn(x); }
double mix(double (*fn)(int8_t, uint16_t, int64_t, float, double)) {
    return fn(-4, 64000, INT64_C(4294967298), 1.5f, -2.25);
}
intptr_t host(void (*fn)(intptr_t), intptr_t data) { fn(data); return data; }
int no_args(int (*fn)(void)) { return fn(); }
#ifndef _WIN32
#include <pthread.h>
typedef struct { int (*fn)(int); int result; } Args;
static void *start(void *raw) {
    Args *a=raw;
    a->result=a->fn(1);
    return 0;
}
int foreign(int (*fn)(int)) {
    Args a={fn,-1}; pthread_t task;
    if(pthread_create(&task,0,start,&a)) return -1;
    if(pthread_join(task,0)) return -2;
    return a.result;
}
#endif
