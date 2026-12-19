#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#include <stdint.h>
static double A(int64_t i, int64_t j) { return 1.0 / (double)((i + j) * (i + j + 1) / 2 + i + 1); }
static void mul_av(int64_t n, const double* v, double* out) {
    for (int64_t i = 0; i < n; i++) { double s = 0; for (int64_t j = 0; j < n; j++) s += A(i, j) * v[j]; out[i] = s; }
}
static void mul_atv(int64_t n, const double* v, double* out) {
    for (int64_t i = 0; i < n; i++) { double s = 0; for (int64_t j = 0; j < n; j++) s += A(j, i) * v[j]; out[i] = s; }
}
static void mul_atav(int64_t n, const double* v, double* out, double* tmp) { mul_av(n, v, tmp); mul_atv(n, tmp, out); }
int main(void) {
    int64_t n = 4000;
    double *u = malloc(n * sizeof(double)), *v = calloc(n, sizeof(double)), *tmp = calloc(n, sizeof(double));
    for (int64_t i = 0; i < n; i++) u[i] = 1;
    for (int k = 0; k < 10; k++) { mul_atav(n, u, v, tmp); mul_atav(n, v, u, tmp); }
    double vbv = 0, vv = 0;
    for (int64_t i = 0; i < n; i++) { vbv += u[i] * v[i]; vv += v[i] * v[i]; }
    printf("%.9f\n", sqrt(vbv / vv));
    return 0;
}
