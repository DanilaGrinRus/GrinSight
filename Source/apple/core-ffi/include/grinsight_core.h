// The rules of GrinSight for a window written in Swift: one JSON text in, one
// JSON text out. On macOS nothing else is offered: the wallet itself is a
// process of its own (ADR-073).
#ifndef GRINSIGHT_CORE_H
#define GRINSIGHT_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gs_answer {
    uint8_t *_Nullable bytes;
    size_t length;
} gs_answer;

// Answers one call. `bytes` may be NULL only with a length of 0. The answer
// belongs to the caller and goes back through gs_free, once.
gs_answer gs_ui_call(const uint8_t *_Nullable bytes, size_t length);

// Wipes and frees an answer of gs_ui_call: the same pointer, the same length.
void gs_free(uint8_t *_Nullable pointer, size_t length);

#ifdef __cplusplus
}
#endif

#endif
