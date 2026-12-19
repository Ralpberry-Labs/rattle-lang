#include <stdio.h>
#include <stdint.h>
int main(void) {
    int64_t size = 4000, max_iter = 100, inside = 0;
    for (int64_t py = 0; py < size; py++) {
        double ci = 2.0 * (double)py / (double)size - 1.0;
        for (int64_t px = 0; px < size; px++) {
            double cr = 2.0 * (double)px / (double)size - 1.5, zr = 0, zi = 0;
            int64_t n = 0;
            while (n < max_iter && zr * zr + zi * zi <= 4.0) {
                double t = zr * zr - zi * zi + cr;
                zi = 2.0 * zr * zi + ci;
                zr = t;
                n++;
            }
            if (n == max_iter) inside++;
        }
    }
    printf("%lld\n", (long long)inside);
    return 0;
}
