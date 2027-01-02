#pragma once

#include "mf_vm.h"
#include "mquickjs.h"

typedef struct {
    bool active;
    bool periodic;
    int32_t id;
    uint32_t period_ms;
    int64_t due_us;
} mf_vm_timer_t;

extern mf_vm_timer_t g_mf_timers[MF_VM_MAX_TIMERS];
extern const mf_vm_host_ops_t *g_mf_host_ops;

/* Origin/hops of the code currently running in the VM */
uint32_t mf_vm_current_origin(void);
uint8_t mf_vm_current_hops(void);

/* For host functions that wait for flash: that time is not the script's */
void mf_vm_extend_deadline(int64_t us);

/* Line-buffered sink for print()/console.log()/exception dumps */
void mf_vm_log_write(void *opaque, const void *buf, size_t len);
