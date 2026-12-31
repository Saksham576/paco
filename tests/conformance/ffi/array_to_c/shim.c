#include <stdint.h>

typedef struct {
    uint8_t id;
    float position[4];
    int16_t tag;
} Vertex;

float sum4(const float *xs) { return xs[0] + xs[1] + xs[2] + xs[3]; }

void double_all(int32_t *xs, int64_t n) {
    for (int64_t i = 0; i < n; i++) xs[i] *= 2;
}

double vertex_sum(Vertex *v) {
    double total = v->id + v->tag;
    for (int i = 0; i < 4; i++) total += v->position[i];
    v->position[3] = 9.0f;
    return total;
}
