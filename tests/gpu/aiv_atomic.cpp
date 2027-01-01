#include <cassert>
#include <cstdint>
#include <climits>
#define __aicore__
#define __global__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#include "aiv_body.hpp"

constexpr int n = 4099;
static __gm__ uint32_t u[n+14];
static __gm__ int32_t s[12];
static __gm__ float f[5];
int main() {
    u[n+13]=s[11]=63;
    f[4]=63;
    serial_Run(u,s,f,n,(n+255)/256,1,1,256,1,1);
    uint32_t a[]={5,0,4,0,7,13,9,11,7,6,14,7,n};
    int32_t b[]={7,0,INT_MAX,INT_MIN,INT_MAX,-5,3,3,15,6,14};
    for (int i=0;i<13;i++) assert(u[i]==a[i]);
    for (int i=0;i<11;i++) assert(s[i]==b[i]);
    assert(f[0]==4.5f && f[1]==0.f && f[2]==4.f && f[3]==n*.25f);
    bool used[n]={};
    for (int i=0;i<n;i++) {
        auto ticket=u[13+i];
        assert(ticket<n && !used[ticket]);
        used[ticket]=true;
    }
    assert(u[n+13]==63 && s[11]==63 && f[4]==63);
}
