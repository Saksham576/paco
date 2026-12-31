#include <stdint.h>

/* Reads `a` and `b` via `*const float` and writes `c[i] = alpha * a[i] + b[i]` via `*mut float`. */
float saxpy_sum(int32_t n, float alpha, const float *a, const float *b, float *c) {
    float sum = 0.0f;
    for (int32_t i = 0; i < n; i++) {
        c[i] = alpha * a[i] + b[i];
        sum += c[i];
    }
    return sum;
}

int32_t sum_bytes(const uint8_t *p, int32_t n) {
    int32_t total = 0;
    for (int32_t i = 0; i < n; i++) {
        total += p[i];
    }
    return total;
}
