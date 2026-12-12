idf_component_register(SRCS "mf_ed25519.c" "logic_verify.c" "logic_slots.c" "logic_http.c"
                       INCLUDE_DIRS "include"
                       PRIV_INCLUDE_DIRS "."
                       REQUIRES mf_abi esp_partition
                       PRIV_REQUIRES nvs_flash esp_http_server esp_timer esp_app_format spi_flash)
