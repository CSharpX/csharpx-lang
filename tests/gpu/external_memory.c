// The producer keeps a real descriptor, separate from the one imported.
// The fake ACL device alias is deliberately inaccessible to the host.
#ifdef __linux__
#define _GNU_SOURCE
#endif
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include "acl_host_queue.h"

static int producer=-1, fault;
static void* pinned;
static const uintptr_t alias=0x500000000000ULL;

int createMapping(void) {
    assert(producer<0);
#ifdef __linux__
    producer=memfd_create("csxx-external-test",MFD_ALLOW_SEALING | MFD_CLOEXEC);
#else
    char path[]="/tmp/csxx-external-test-XXXXXX";
    producer=mkstemp(path);
    assert(producer>=0 && !unlink(path));
#endif
    assert(producer>=0 && !ftruncate(producer,8192));
#ifdef __linux__
    assert(!fcntl(producer,F_ADD_SEALS,F_SEAL_SHRINK|F_SEAL_GROW));
#endif
    assert(lseek(producer,31,SEEK_SET)==31);
    return dup(producer);
}
int makeReadOnly(void) { return open("/dev/null",O_RDONLY); }
int isOpen(int fd) { return fcntl(fd,F_GETFD)!=-1; }
void discardFile(int fd) { assert(!close(fd)); }
void endMapping(void) {
    assert(!pinned && lseek(producer,0,SEEK_CUR)==31);
    assert(!close(producer));
    producer=-1;
}
int readShared(int offset) {
    unsigned char value=0;
    assert(pread(producer,&value,1,offset)==1);
    return value;
}
void writeShared(int offset,int value) {
    unsigned char b=(unsigned char)value;
    assert(pwrite(producer,&b,1,offset)==1);
}
void setFault(int mode) { fault=mode; }
int registered(void) { return pinned ? 1 : 0; }
int aclrtHostRegisterV2(void* address,uint64_t bytes,uint32_t flags) {
    assert(address && !((uintptr_t)address%4096) && !pinned && bytes==8192);
    assert(flags==0x10000002);
    if (fault==1) return 711;
    pinned=address;
    return 0;
}
int aclrtHostGetDevicePointer(void* address,void** ptr,uint32_t flags) {
    assert(address==pinned && flags==0);
    if (fault==2 || fault==4) return 712;
    *ptr=(void*)alias;
    return 0;
}
int aclrtHostUnregister(void* address) {
    assert(address==pinned);
    if (fault==3 || fault==4) return 713;
    pinned=NULL;
    return 0;
}
static uint8_t device[8192];
void* deviceMemory(void) { return device; }
int aclrtMemcpy(void* dst,uint64_t capacity,const void* src,uint64_t bytes,int kind) {
    assert(bytes<=capacity && bytes<=sizeof(device));
    assert((kind==1 && dst==device) || (kind==2 && src==device));
    assert((uintptr_t)src<alias || (uintptr_t)src>=alias+8192);
    assert((uintptr_t)dst<alias || (uintptr_t)dst>=alias+8192);
    memcpy(dst,src,(size_t)bytes);
    return 0;
}
