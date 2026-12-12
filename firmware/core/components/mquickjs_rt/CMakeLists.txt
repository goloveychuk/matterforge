# bellard/mquickjs is compiled straight from the pinned copy in firmware/bench (no duplicate sources) with the
# shared 32-bit stdlib/atom tables from shared/mquickjs/generated. private_include/mquickjs_atom.h redirects the
# upstream `#include "mquickjs_atom.h"` to mquickjs_atom_32.h (and keeps bench's own generated dir out of the path).
set(upstream "../../../bench/components/mquickjs/upstream")
set(generated "../../../../shared/mquickjs/generated")
set(upstream_srcs "${upstream}/mquickjs.c" "${upstream}/dtoa.c" "${upstream}/libm.c" "${upstream}/cutils.c")

idf_component_register(SRCS "mf_vm.c" "mf_host.c" ${upstream_srcs}
                       INCLUDE_DIRS "include"
                       PRIV_INCLUDE_DIRS "private_include" "." "${upstream}" "${generated}"
                       REQUIRES mf_abi
                       PRIV_REQUIRES hal_bridge esp_timer)

target_compile_options(${COMPONENT_LIB} PRIVATE -D_GNU_SOURCE -fno-math-errno -fno-trapping-math)
# Unmodified upstream code: silence its warnings, keep ours
set_source_files_properties(${upstream_srcs} TARGET_DIRECTORY ${COMPONENT_LIB} PROPERTIES COMPILE_OPTIONS "-w")
