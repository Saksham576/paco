/* Each `*_next` returns its argument with one added to every field, and each
 * `*_round` does the same through a function written in Paco. */
#include <stdint.h>

struct Ints { int32_t a; int32_t b; };
struct Longs { int64_t a; int64_t b; };
struct Doubles { double a; double b; };
struct Floats { float a; float b; float c; float d; };
struct Mixed { int64_t a; double b; };
struct Large { int64_t a; int64_t b; int64_t c; };
struct Bytes { uint8_t a; uint8_t b; uint8_t c; };
struct Array { float v[3]; };
struct Point { float x; float y; };
struct Nested { struct Point at; int32_t n; };
union Number { int64_t i; double d; };

struct Ints ints_next(struct Ints s);
struct Ints ints_round(struct Ints s);
struct Ints paco_ints(struct Ints s);

struct Ints ints_next(struct Ints s) { s.a += 1; s.b += 1; return s; }
struct Ints ints_round(struct Ints s) { return paco_ints(s); }

struct Longs longs_next(struct Longs s);
struct Longs longs_round(struct Longs s);
struct Longs paco_longs(struct Longs s);

struct Longs longs_next(struct Longs s) { s.a += 1; s.b += 1; return s; }
struct Longs longs_round(struct Longs s) { return paco_longs(s); }

struct Doubles doubles_next(struct Doubles s);
struct Doubles doubles_round(struct Doubles s);
struct Doubles paco_doubles(struct Doubles s);

struct Doubles doubles_next(struct Doubles s) { s.a += 1; s.b += 1; return s; }
struct Doubles doubles_round(struct Doubles s) { return paco_doubles(s); }

struct Floats floats_next(struct Floats s);
struct Floats floats_round(struct Floats s);
struct Floats paco_floats(struct Floats s);

struct Floats floats_next(struct Floats s) { s.a += 1; s.b += 1; s.c += 1; s.d += 1; return s; }
struct Floats floats_round(struct Floats s) { return paco_floats(s); }

struct Mixed mixed_next(struct Mixed s);
struct Mixed mixed_round(struct Mixed s);
struct Mixed paco_mixed(struct Mixed s);

struct Mixed mixed_next(struct Mixed s) { s.a += 1; s.b += 1; return s; }
struct Mixed mixed_round(struct Mixed s) { return paco_mixed(s); }

struct Large large_next(struct Large s);
struct Large large_round(struct Large s);
struct Large paco_large(struct Large s);

struct Large large_next(struct Large s) { s.a += 1; s.b += 1; s.c += 1; return s; }
struct Large large_round(struct Large s) { return paco_large(s); }

struct Bytes bytes_next(struct Bytes s);
struct Bytes bytes_round(struct Bytes s);
struct Bytes paco_bytes(struct Bytes s);

struct Bytes bytes_next(struct Bytes s) { s.a += 1; s.b += 1; s.c += 1; return s; }
struct Bytes bytes_round(struct Bytes s) { return paco_bytes(s); }

struct Array array_next(struct Array s);
struct Array array_round(struct Array s);
struct Array paco_array(struct Array s);

struct Array array_next(struct Array s) { s.v[0] += 1; s.v[1] += 1; s.v[2] += 1; return s; }
struct Array array_round(struct Array s) { return paco_array(s); }

struct Nested nested_next(struct Nested s);
struct Nested nested_round(struct Nested s);
struct Nested paco_nested(struct Nested s);

struct Nested nested_next(struct Nested s) { s.at.x += 1; s.at.y += 1; s.n += 1; return s; }
struct Nested nested_round(struct Nested s) { return paco_nested(s); }

union Number number_next(union Number s);
union Number number_round(union Number s);
union Number paco_number(union Number s);

union Number number_next(union Number s) { s.d += 1; return s; }
union Number number_round(union Number s) { return paco_number(s); }

/* Five of System V's six integer registers are taken, so `s` goes on the
 * stack whole and `g` still arrives in the sixth. */
int64_t crowded(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, struct Longs s, int64_t g);
int64_t paco_crowded(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, struct Longs s, int64_t g);
int64_t crowded_round(void);

int64_t crowded(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, struct Longs s, int64_t g) {
    return a + 10 * b + 100 * c + 1000 * d + 10000 * e + 100000 * s.a + 1000000 * s.b + 10000000 * g;
}

int64_t crowded_round(void) {
    struct Longs s = { 6, 7 };
    return paco_crowded(1, 2, 3, 4, 5, s, 8);
}

/* `s` no longer fits in the eight integer registers of AAPCS64, nor `f` and
 * `t` in the eight float ones, and nothing after them may use what is left. */
double full(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g, struct Longs s, int32_t h,
            double i, double j, double k, double l, double m, double n, struct Floats t, struct Array u, float o,
            struct Bytes p, struct Large q);
double paco_full(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g, struct Longs s,
                 int32_t h, double i, double j, double k, double l, double m, double n, struct Floats t,
                 struct Array u, float o, struct Bytes p, struct Large q);
double full_round(void);

double full(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g, struct Longs s, int32_t h,
            double i, double j, double k, double l, double m, double n, struct Floats t, struct Array u, float o,
            struct Bytes p, struct Large q) {
    double ints = (double)(a + b + c + d + e + f + g + 100 * s.a + 200 * s.b + 1000 * h);
    double floats = i + j + k + l + m + n + 10 * t.a + 20 * t.b + 30 * t.c + 40 * t.d;
    double rest = 3 * u.v[0] + 5 * u.v[1] + 7 * u.v[2] + 11 * o + p.a + 2 * p.b + 3 * p.c;
    return ints + floats + rest + (double)(q.a + 2 * q.b + 3 * q.c);
}

double full_round(void) {
    struct Longs s = { 8, 9 };
    struct Floats t = { 1, 2, 3, 4 };
    struct Array u = { { 5, 6, 7 } };
    struct Bytes p = { 1, 2, 3 };
    struct Large q = { 10, 20, 30 };
    return paco_full(1, 2, 3, 4, 5, 6, 7, s, 10, 1, 2, 3, 4, 5, 6, t, u, 8, p, q);
}

/* Calls back through a pointer, with an enum in the struct. */
struct Tagged { int32_t kind; double value; };
typedef struct Tagged (*visitor)(struct Tagged, int32_t);
struct Tagged visit(visitor f, struct Tagged s);
visitor doubler(void);

struct Tagged visit(visitor f, struct Tagged s) { return f(f(s, 1), 2); }

static struct Tagged twice(struct Tagged s, int32_t by) {
    s.value = s.value * 2 + by;
    s.kind = 1 - s.kind;
    return s;
}

visitor doubler(void) { return twice; }
