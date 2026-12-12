/* I2C master: repeated-start write/read with a per-device clock-stretch (SCL wait) timeout. */
#include "esp_log.h"

#include "hal_priv.h"

esp_err_t hal_i2c_open(mf_bus_t *b)
{
    const mf_cfg_i2c_t *c = &b->u.i2c.cfg;
    i2c_master_bus_config_t cfg = {
        .i2c_port = (c->port == 0 || c->port == 0xFF) ? -1 : c->port,
        .sda_io_num = c->sda,
        .scl_io_num = c->scl,
        .clk_source = I2C_CLK_SRC_DEFAULT,
        .glitch_ignore_cnt = 7,
        .flags.enable_internal_pullup = c->internal_pullup ? 1 : 0,
    };
    return i2c_new_master_bus(&cfg, &b->u.i2c.bus);
}

void hal_i2c_close(mf_bus_t *b)
{
    for (int i = 0; i < MF_I2C_MAX_DEVS; i++) {
        if (b->u.i2c.devs[i].dev) i2c_master_bus_rm_device(b->u.i2c.devs[i].dev);
    }
    if (b->u.i2c.bus) i2c_del_master_bus(b->u.i2c.bus);
}

static i2c_master_dev_handle_t device_for(mf_bus_t *b, uint8_t addr)
{
    int free_slot = -1;
    for (int i = 0; i < MF_I2C_MAX_DEVS; i++) {
        if (b->u.i2c.devs[i].dev && b->u.i2c.devs[i].addr == addr) return b->u.i2c.devs[i].dev;
        if (!b->u.i2c.devs[i].dev && free_slot < 0) free_slot = i;
    }
    if (free_slot < 0) return NULL;
    const mf_cfg_i2c_t *c = &b->u.i2c.cfg;
    i2c_device_config_t dev = {
        .dev_addr_length = I2C_ADDR_BIT_LEN_7,
        .device_address = addr,
        .scl_speed_hz = c->freq_hz ? c->freq_hz : 100000,
        .scl_wait_us = (c->clock_stretch_ms ? c->clock_stretch_ms : 50) * 1000u,
    };
    if (i2c_master_bus_add_device(b->u.i2c.bus, &dev, &b->u.i2c.devs[free_slot].dev) != ESP_OK) return NULL;
    b->u.i2c.devs[free_slot].addr = addr;
    return b->u.i2c.devs[free_slot].dev;
}

esp_err_t mf_hal_i2c_write_read(uint8_t bus_id, uint8_t addr, const uint8_t *tx, size_t tx_len, uint8_t *rx,
                                size_t rx_len)
{
    esp_err_t err = ESP_ERR_NOT_FOUND;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_I2C);
    i2c_master_dev_handle_t dev = b ? device_for(b, addr) : NULL;
    if (dev) {
        int timeout = b->u.i2c.cfg.timeout_ms ? b->u.i2c.cfg.timeout_ms : 100;
        if (tx_len && rx_len) {
            err = i2c_master_transmit_receive(dev, tx, tx_len, rx, rx_len, timeout); /* repeated start */
        } else if (rx_len) {
            err = i2c_master_receive(dev, rx, rx_len, timeout);
        } else {
            err = i2c_master_transmit(dev, tx, tx_len, timeout);
        }
    } else if (b) {
        err = ESP_ERR_NO_MEM;
    }
    HAL_UNLOCK();
    return err;
}
