/*
 * MatterForge device JS VM: bellard/mquickjs with the shared 32-bit stdlib (shared/mquickjs/mf_stdlib.c ->
 * generated/mf_stdlib_32.h), a static CONFIG_MF_VM_ARENA_SIZE heap arena, a relocated bytecode copy (static
 * CONFIG_MF_VM_BC_MAX_SIZE buffer or a grow-only exact-size heap block, CONFIG_MF_VM_BC_STORAGE) and a 50 ms
 * interrupt-handler watchdog around every entry into JS.
 *
 * Not thread-safe: every function except mf_vm_set_host_ops() must be called from vm_task.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"
#include "sdkconfig.h"

#ifdef __cplusplus
extern "C" {
#endif

#define MF_VM_ARENA_SIZE   CONFIG_MF_VM_ARENA_SIZE
#define MF_VM_BC_MAX_SIZE  CONFIG_MF_VM_BC_MAX_SIZE
#define MF_VM_SLICE_MS     50  /* JS_SetInterruptHandler budget per __mf_dispatch() */
#define MF_VM_INIT_MS      250 /* budget for the bundle top level + __mf_init() (driver bring-up) */
#define MF_VM_MAX_TIMERS   16

/* __mf.after()/__mf.every() timers fire as __mf_dispatch(MF_VM_TIMER_HANDLER, timerId) */
#define MF_VM_TIMER_HANDLER 0

typedef enum {
    MF_VM_OK        = 0,
    MF_VM_EXCEPTION = -1, /* uncaught JS exception */
    MF_VM_WATCHDOG  = -2, /* interrupted after MF_VM_SLICE_MS */
    MF_VM_NOT_READY = -3, /* no bundle loaded / no __mf_dispatch */
} mf_vm_result_t;

/* Matter accessors implemented by the core (Shadow Attribute Cache + matter_task). `origin` is an mf_origin_t
 * (MF_ORIGIN_JS_LAMBDA_BASE + handler_id) and `hops` the EventBus hop count of the event being handled. */
typedef struct {
    bool (*matter_set)(uint16_t local_ep, uint32_t cluster_id, uint32_t attr_id, double value, uint32_t origin,
                       uint8_t hops);
    /* Returns 0 when unknown, 1 for a number, 2 for a boolean */
    int (*matter_get)(uint16_t local_ep, uint32_t cluster_id, uint32_t attr_id, double *value);
    bool (*matter_invoke)(uint16_t local_ep, uint32_t cluster_id, uint32_t cmd_id, double arg, uint32_t origin,
                          uint8_t hops);
} mf_vm_host_ops_t;

void mf_vm_set_host_ops(const mf_vm_host_ops_t *ops);

/* JS_NewContext -> JS_RelocateBytecode -> JS_LoadBytecode -> JS_Run -> __mf_init(). `bc` (canonical base_addr==0
 * `mqjs -m32` bytecode, usually XIP flash) is copied into the bytecode buffer first. Replaces any loaded bundle.
 * ESP_ERR_NO_MEM (heap storage only) means the device is short of contiguous RAM, not that the bundle is bad. */
esp_err_t mf_vm_load_bytecode(const uint8_t *bc, size_t len);
void mf_vm_unload(void);
bool mf_vm_loaded(void);

/* Calls globalThis.__mf_dispatch(handler_id, arg) under the MF_VM_SLICE_MS watchdog. */
mf_vm_result_t mf_vm_dispatch(uint16_t handler_id, double arg);
/* EventBus hop count of the event about to be dispatched (propagated to matterSet/matterInvoke). */
void mf_vm_set_event_hops(uint8_t hops);

/* Timers: microseconds until the earliest one is due (-1 = none), and firing of every due timer. */
int64_t mf_vm_timer_next_due_us(void);
void mf_vm_run_due_timers(void);

uint32_t mf_vm_watchdog_trips(void);
void mf_vm_reset_watchdog_trips(void);
const char *mf_vm_last_error(void);

#ifdef __cplusplus
}
#endif
