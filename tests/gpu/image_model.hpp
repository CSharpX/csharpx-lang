// CPU driver for the generated Ascend scalar image programs. Use a
// distinct Clang address space for AIV global pointers so that an
// accidental unqualified pointer conversion fails the model build.
#include <cassert>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <map>
#define __global__
#define __aicore__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
static struct { int x,y,z; } threadIdx, blockIdx;
enum class mem_dsb_t { DSB_DDR };
enum { ACL_RT_THREAD_LEVEL };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
static std::map<uintptr_t,size_t> deviceBlocks,hostBlocks;
static int streamToken;
static int primaryContext;
static thread_local void* currentContext;
static bool active;
static std::map<void*,bool> events;
#ifdef CONDITION_FAILURES
static int checks, releases;
#elif defined(CONDITION_COUNTS)
static int checks, uploads;
#endif
static bool inside(void const* p,size_t n) {
    const auto k=uintptr_t(p);
    auto it=deviceBlocks.upper_bound(k);
    if (it==deviceBlocks.begin()) return false;
    --it;
    return n<=it->second && (k-it->first)<=it->second-n;
}
extern "C" {
int aclInit(const char*) { return 0; }
int aclFinalizeReference(void*) {
    assert(deviceBlocks.empty() && hostBlocks.empty() && events.empty() && !active);
    assert(primaryContext==0);
#ifdef CONDITION_COUNTS
    assert(uploads==5 && checks==39);
#endif
    return 0;
}
int aclrtCreateStream(void** s) {
    assert(!active);
    active=true;
    *s=&streamToken;
    return 0;
}
int aclrtSynchronizeStream(void* s) { assert(active && s==&streamToken); return 0; }
int aclmdlRICaptureGetInfo(void* s,int* status,void** model) {
    aclrtSynchronizeStream(s);
    *status=0;
    *model=nullptr;
    return 0;
}
int aclrtCreateEventWithFlag(void** e,unsigned flags) {
    *e=std::malloc(1);
    assert(flags==1 && *e && events.emplace(*e,false).second);
    return 0;
}
int aclrtRecordEvent(void* e,void* s) {
    aclrtSynchronizeStream(s);
    events.at(e)=true;
    return 0;
}
int aclrtQueryEventStatus(void* e,int* state) { *state=events.at(e); return 0; }
int aclrtSynchronizeEvent(void* e) { assert(events.at(e)); return 0; }
int aclrtDestroyEvent(void* e) {
    assert(events.erase(e)==1);
    std::free(e);
    return 0;
}
int aclrtDestroyStream(void* s) {
    aclrtSynchronizeStream(s);
    active=false;
    return 0;
}
int aclrtGetDevice(int* d) { *d=0; return 0; }
int aclrtSetDevice(int d) {
    assert(d==0);
    ++primaryContext;
    currentContext=&primaryContext;
    return 0;
}
int aclrtGetCurrentContext(void** context) {
    assert(context && primaryContext>0 && currentContext==&primaryContext);
    *context=currentContext;
    return 0;
}
int aclrtSetCurrentContext(void* context) {
    assert(primaryContext>0 && context==&primaryContext);
    currentContext=context;
    return 0;
}
int aclrtResetDevice(int d) {
    assert(d==0 && primaryContext>0);
    if (!--primaryContext) currentContext=nullptr;
    return 0;
}
int aclrtGetDeviceCount(unsigned* count) { *count=1; return 0; }
int aclrtGetLastError(int level) { assert(level==ACL_RT_THREAD_LEVEL); return 0; }
int aclrtSynchronizeDevice() { return 0; }
int aclrtMallocHost(void** ptr,size_t size) {
    *ptr=std::malloc(size);
    assert(*ptr && hostBlocks.emplace(uintptr_t(*ptr),size).second);
    return 0;
}
int aclrtFreeHost(void* ptr) {
    assert(hostBlocks.erase(uintptr_t(ptr))==1);
    std::free(ptr);
    return 0;
}
int aclrtMalloc(void** ptr,size_t size,int policy) {
    assert(policy==2 && size!=0);
    *ptr=std::malloc(size);
    assert(*ptr && deviceBlocks.emplace(uintptr_t(*ptr),size).second);
    return 0;
}
int aclrtFree(void* ptr) {
#ifdef CONDITION_FAILURES
    if (deviceBlocks.at(uintptr_t(ptr))==64 && !releases++) return 942;
#endif
    assert(deviceBlocks.erase(uintptr_t(ptr))==1);
    std::free(ptr);
    return 0;
}
int aclrtPointerGetAttributes(const void* ptr,unsigned* attrs) {
    attrs[0]=0;
    attrs[1]=inside(ptr,1) ? 1 : 0;
    return 0;
}
int aclrtMemcpy(void* dst,size_t capacity,const void* src,size_t size,int kind) {
    assert(size<=capacity && kind==int(inside(dst,size))+2*int(inside(src,size)));
    std::memcpy(dst,src,size);
    return 0;
}
int aclrtMemset(void* dst,size_t capacity,int value,size_t n) {
    assert(n<=capacity && inside(dst,n));
    std::memset(dst,value,n);
    return 0;
}
int aclrtMemcpyAsync(void* dst,size_t capacity,const void* src,size_t size,int kind,void* stream) {
    aclrtSynchronizeStream(stream);
#ifdef CONDITION_FAILURES
    if (kind==2 && size==4 && !checks++) return 941;
#elif defined(CONDITION_COUNTS)
    if (kind==2 && size==4) ++checks;
    if (kind==1 && size==128) ++uploads;
#endif
    return aclrtMemcpy(dst,capacity,src,size,kind);
}
int aclrtMemcpy2d(void* dst,size_t dp,const void* src,size_t sp,size_t width,size_t rows,int kind) {
    assert(dp>=width && sp>=width);
    for (size_t r=0; r<rows; ++r) aclrtMemcpy((char*)dst+r*dp,width,(const char*)src+r*sp,width,kind);
    return 0;
}
}
