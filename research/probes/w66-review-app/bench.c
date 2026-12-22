#include <stdio.h>
#include <stdint.h>
#include <time.h>
static inline uint64_t fnv64(const uint8_t *p, size_t n){uint64_t h=0xcbf29ce484222325ULL;for(size_t i=0;i<n;i++){h^=p[i];h*=0x100000001b3ULL;}return h;}
int main(){struct timespec a,b; clock_gettime(CLOCK_MONOTONIC,&a); uint8_t m[8]={1,2,3,4,5,6,7,8}; uint64_t h=0; for(uint64_t i=0;i<100000000ULL;i++){m[0]=(uint8_t)i;m[1]=(uint8_t)(i>>8);h^=fnv64(m,8);} clock_gettime(CLOCK_MONOTONIC,&b); double s=(b.tv_sec-a.tv_sec)+(b.tv_nsec-a.tv_nsec)/1e9; printf("100M 8-byte hashes h=%llx %.3f s\n",(unsigned long long)h,s);}
