#include <stdio.h>
#include <stdint.h>
int main(void) {
    int64_t limit = 10000000, best = 0, best_n = 0;
    for (int64_t start = 1; start < limit; start++) {
        int64_t n = start, steps = 0;
        while (n != 1) { if (n % 2 == 0) n = n / 2; else n = 3 * n + 1; steps++; }
        if (steps > best) { best = steps; best_n = start; }
    }
    printf("%lld %lld\n", (long long)best_n, (long long)best);
    return 0;
}
