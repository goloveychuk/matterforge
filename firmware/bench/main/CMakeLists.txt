idf_component_register(SRCS "app_main.cpp"
                       PRIV_INCLUDE_DIRS "."
                       PRIV_REQUIRES esp_matter nvs_flash mquickjs)
target_compile_options(${COMPONENT_LIB} PRIVATE "-DCHIP_HAVE_CONFIG_H")
