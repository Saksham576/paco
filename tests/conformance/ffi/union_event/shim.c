#include <stdint.h>

struct Key { uint32_t type; int32_t code; };
struct Motion { uint32_t type; float x; float y; };
union Event { uint32_t type; struct Key key; struct Motion motion; };

void next_event(union Event *e);

void next_event(union Event *e) { e->motion.type = 2; e->motion.x = 1.5f; e->motion.y = 2.5f; }
