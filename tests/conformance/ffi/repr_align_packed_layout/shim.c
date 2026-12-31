#include <stddef.h>
#include <stdint.h>

#ifdef _MSC_VER
#define ALIGNED(n) __declspec(align(n))
#define ALIGN_OF(type) __alignof(type)
#else
#define ALIGNED(n) _Alignas(n)
#define ALIGN_OF(type) _Alignof(type)
#endif

struct Line { ALIGNED(64) uint8_t a; };
#pragma pack(push, 1)
struct Header { uint8_t tag; uint32_t len; int64_t at; double ratio; };
#pragma pack(pop)
struct Holder { uint8_t flag; struct Line line; };

int64_t line_size(void) { return sizeof(struct Line); }
int64_t line_align(void) { return ALIGN_OF(struct Line); }
int64_t header_size(void) { return sizeof(struct Header); }
int64_t header_at(void) { return offsetof(struct Header, at); }
int64_t header_ratio(void) { return offsetof(struct Header, ratio); }
int64_t holder_size(void) { return sizeof(struct Holder); }
int64_t holder_line(void) { return offsetof(struct Holder, line); }
double header_sum(const struct Header *h) { return h->tag + h->len + h->at + h->ratio; }
void header_fill(struct Header *h) { h->tag = 10; h->len = 4000000000u; h->at = -30; h->ratio = 40.25; }
int64_t misalignment(const struct Line *p) { return (int64_t)((uintptr_t)p % 64); }
