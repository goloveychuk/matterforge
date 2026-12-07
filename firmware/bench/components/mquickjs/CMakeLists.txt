set(srcs)
if(CONFIG_ENABLE_MQUICKJS)
    set(srcs "esp_port.c"
             "upstream/mquickjs.c"
             "upstream/dtoa.c"
             "upstream/libm.c"
             "upstream/cutils.c")
endif()

# Requirements must be unconditional: CONFIG_* is not yet known during IDF's early requirement expansion
idf_component_register(SRCS ${srcs}
                       INCLUDE_DIRS "include"
                       PRIV_INCLUDE_DIRS "upstream" "generated"
                       PRIV_REQUIRES esp_timer)

if(CONFIG_ENABLE_MQUICKJS)
    target_compile_options(${COMPONENT_LIB} PRIVATE -D_GNU_SOURCE -fno-math-errno -fno-trapping-math -w)
endif()
