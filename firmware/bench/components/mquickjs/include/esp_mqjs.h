#pragma once

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Evaluates `src` in a fresh mquickjs context backed by a `mem_size`-byte heap. Returns 0 on success. */
int esp_mqjs_eval(const char *src, size_t mem_size);

#ifdef __cplusplus
}
#endif
