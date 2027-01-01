idf_component_register(SRCS "mf_ed25519.c" "logic_verify.c" "logic_slots.c" "logic_http.c" "mf_ota_verify.c" "mf_delta.c" "mf_ota.c"
                       INCLUDE_DIRS "include" "."
                       REQUIRES mf_abi esp_partition cluster_wrappers
                       PRIV_REQUIRES nvs_flash esp_http_server esp_timer esp_app_format spi_flash app_update)
