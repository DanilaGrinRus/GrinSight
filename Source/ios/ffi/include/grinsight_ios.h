// The wallet inside the program, for iPhone: no program may start another
// there. The rules of the window are in grinsight_core.h, in the same library.
#ifndef GRINSIGHT_IOS_H
#define GRINSIGHT_IOS_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Names the helpers built into this program. Before any other call of the
// library, more than once does no harm.
void gs_prepare(void);

enum {
    GS_HOST_STARTED = 0,
    // the arguments are not a JSON list of texts
    GS_HOST_BAD_ARGUMENTS = 1,
    // the wallet started before has not ended yet; it cannot be cut off
    GS_HOST_STILL_ENDING = 2,
    GS_HOST_NOT_STARTED = 3
};

// Starts the wallet on threads of its own. It reads requests from `input` and
// writes answers to `output`, one line each. Both descriptors belong to the
// library from here on, whatever the answer is. The wallet ends when `input`
// ends: it locks the profile and closes `output`.
int32_t gs_host_start(const uint8_t *_Nullable arguments, size_t length, int32_t input, int32_t output);

// 1 while the wallet started last still runs, 0 otherwise.
int32_t gs_host_running(void);

// A network appeared, or the program is on the screen again: the wallet looks
// for peers anew on the route the owner chose. Nothing else changes.
void gs_network_ready(void);

#ifdef __cplusplus
}
#endif

#endif
