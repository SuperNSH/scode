#include <stdio.h>
#include <stdint.h>
#include <string.h>

static inline uint64_t fnv64(const uint8_t *p, size_t n) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < n; i++) {
        h ^= (uint64_t)p[i];
        h *= 0x100000001b3ULL;
    }
    return h;
}

static void msg_from_state(uint64_t state, uint8_t out[9]) {
    for (int i = 0; i < 9; i++) {
        out[i] = (uint8_t)(0x20 + (state % 95));
        state /= 95;
    }
}

static uint64_t F(uint64_t state) {
    uint8_t m[9];
    msg_from_state(state, m);
    return fnv64(m, 9) >> 8;
}

int main(void) {
    const uint64_t MASK = (1ULL << 56) - 1;
    for (uint64_t seed = 1; seed < 100000; seed++) {
        uint64_t x0 = (seed * 0x9e3779b97f4a7c15ULL) & MASK;
        uint64_t tort = F(x0), hare = F(F(x0));
        while (tort != hare) { tort = F(tort); hare = F(F(hare)); }
        uint64_t mu = 0; tort = x0;
        while (tort != hare) { tort = F(tort); hare = F(hare); mu++; }
        uint64_t lam = 1; hare = F(tort);
        while (tort != hare) { hare = F(hare); lam++; }
        if (mu == 0) continue;
        uint64_t ga = x0;
        for (uint64_t i = 0; i + 1 < mu; i++) ga = F(ga);
        uint64_t gb = ga;
        for (uint64_t i = 0; i < lam; i++) gb = F(gb);
        uint8_t m1[9], m2[9];
        msg_from_state(ga, m1); msg_from_state(gb, m2);
        if (memcmp(m1, m2, 9) == 0) continue;
        uint64_t h1 = fnv64(m1, 9), h2 = fnv64(m2, 9);
        if ((h1 >> 8) != (h2 >> 8)) continue;
        uint8_t d = (uint8_t)(h1 ^ h2);
        int found = 0; uint8_t p1 = 0, p2 = 0;
        for (int x = 0x20; x <= 0x7e && !found; x++) { int y = x ^ d; if (y >= 0x20 && y <= 0x7e) { p1 = (uint8_t)x; p2 = (uint8_t)y; found = 1; } }
        if (!found) continue;
        uint8_t M1[10], M2[10]; memcpy(M1, m1, 9); M1[9] = p1; memcpy(M2, m2, 9); M2[9] = p2;
        uint64_t H1 = fnv64(M1, 10), H2 = fnv64(M2, 10);
        if (H1 != H2 || memcmp(M1, M2, 10) == 0) continue;
        printf("seed=%llu mu=%llu lam=%llu hash=%016llx\n", (unsigned long long)seed, (unsigned long long)mu, (unsigned long long)lam, (unsigned long long)H1);
        printf("M1="); for (int i=0;i<10;i++) printf("%02x", M1[i]); printf(" text=\"%.10s\"\n", M1);
        printf("M2="); for (int i=0;i<10;i++) printf("%02x", M2[i]); printf(" text=\"%.10s\"\n", M2);
        return 0;
    }
    fprintf(stderr, "no collision\n");
    return 1;
}
