idf_component_register(SRCS "app_main.cpp" "event_bus.cpp" "matter_bridge.cpp" "vm_task.cpp" "core_tasks.cpp"
                            "mf_matter_ota.cpp" "mf_commissioning.cpp" "light_link.cpp" "own_fabric.cpp"
                       PRIV_INCLUDE_DIRS "."
                       PRIV_REQUIRES esp_matter nvs_flash esp_timer app_update mbedtls mf_abi cluster_wrappers
                                     hal_bridge mquickjs_rt logic_loader)
target_compile_options(${COMPONENT_LIB} PRIVATE "-DCHIP_HAVE_CONFIG_H")
