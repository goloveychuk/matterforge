# libcluster_wrappers.a: one object per wrap_* symbol so device_manifest.o pulls in only the selected clusters.
set(wrappers wrap_temp_sensor wrap_humidity_sensor wrap_occupancy_sensor wrap_on_off wrap_level_control
             wrap_color_control wrap_window_covering wrap_fan_control wrap_thermostat wrap_door_lock
             wrap_elec_power wrap_switch)
list(TRANSFORM wrappers APPEND ".cpp" OUTPUT_VARIABLE wrapper_srcs)

idf_component_register(SRCS "core_dispatch.cpp" ${wrapper_srcs}
                       INCLUDE_DIRS "include"
                       REQUIRES mf_abi
                       PRIV_REQUIRES esp_matter)

target_compile_options(${COMPONENT_LIB} PRIVATE -ffunction-sections -fdata-sections "-DCHIP_HAVE_CONFIG_H")
