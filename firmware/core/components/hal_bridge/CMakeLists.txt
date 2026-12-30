idf_component_register(SRCS "hal_core.c" "hal_gpio.c" "hal_i2c.c" "hal_pwm_adc.c" "hal_uart_rmt.c" "hal_kv.c"
                            "hal_ac_dimmer.c" "mf_mains.c"
                       INCLUDE_DIRS "include"
                       PRIV_INCLUDE_DIRS "."
                       REQUIRES mf_abi esp_driver_i2c esp_driver_rmt esp_adc
                       PRIV_REQUIRES esp_driver_gpio esp_driver_ledc esp_driver_mcpwm esp_driver_uart esp_timer nvs_flash hal soc)
