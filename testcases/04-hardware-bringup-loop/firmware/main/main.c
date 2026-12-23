// Power-up self-test of the case 1 board: line levels, I2C scan, one SHT40 reading.
// Every report is one JSON line on the USB serial port. It drives no pin except SDA/SCL.
#include <stdio.h>

#include "driver/gpio.h"
#include "driver/i2c_master.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

// Pins as wired on the board (testcases/01-mcu-sht40-board/schematic.json).
#define PIN_SDA GPIO_NUM_4
#define PIN_SCL GPIO_NUM_5
#define PIN_IO2 GPIO_NUM_2
#define PIN_IO8 GPIO_NUM_8
#define PIN_BOOT GPIO_NUM_9

// SHT4x datasheet: SHT40-AD1B address p.15, command 0xFD p.10, CRC p.9, conversion p.10.
#define SHT40_ADDR 0x44
#define SHT40_MEASURE_HIGH 0xFD
#define SHT40_WAIT_MS 10
#define I2C_TIMEOUT_MS 50
#define REPORT_PERIOD_MS 2000

static uint8_t crc8(const uint8_t *data, int len)
{
    uint8_t crc = 0xFF;
    for (int i = 0; i < len; i++) {
        crc ^= data[i];
        for (int bit = 0; bit < 8; bit++) {
            crc = (crc & 0x80) ? (uint8_t)((crc << 1) ^ 0x31) : (uint8_t)(crc << 1);
        }
    }
    return crc;
}

/// Levels with the internal pulls off, so a missing external resistor shows.
static void report_lines(void)
{
    const gpio_num_t pins[] = {PIN_SDA, PIN_SCL, PIN_IO2, PIN_IO8, PIN_BOOT};
    for (int i = 0; i < sizeof(pins) / sizeof(pins[0]); i++) {
        gpio_reset_pin(pins[i]);
        gpio_set_direction(pins[i], GPIO_MODE_INPUT);
        gpio_set_pull_mode(pins[i], GPIO_FLOATING);
    }
    vTaskDelay(pdMS_TO_TICKS(10));
    printf("{\"selftest\":\"lines\",\"SDA\":%d,\"SCL\":%d,\"IO2\":%d,\"IO8\":%d,\"BOOT\":%d}\n",
           gpio_get_level(PIN_SDA), gpio_get_level(PIN_SCL), gpio_get_level(PIN_IO2),
           gpio_get_level(PIN_IO8), gpio_get_level(PIN_BOOT));
}

static void report_scan(i2c_master_bus_handle_t bus)
{
    printf("{\"selftest\":\"scan\",\"found\":[");
    const char *separator = "";
    for (int address = 0x08; address <= 0x77; address++) {
        if (i2c_master_probe(bus, address, I2C_TIMEOUT_MS) == ESP_OK) {
            printf("%s\"0x%02x\"", separator, address);
            separator = ",";
        }
    }
    printf("]}\n");
}

static void report_sensor(i2c_master_dev_handle_t sensor)
{
    const uint8_t command = SHT40_MEASURE_HIGH;
    uint8_t raw[6];
    esp_err_t err = i2c_master_transmit(sensor, &command, 1, I2C_TIMEOUT_MS);
    if (err == ESP_OK) {
        vTaskDelay(pdMS_TO_TICKS(SHT40_WAIT_MS) + 1);
        err = i2c_master_receive(sensor, raw, sizeof(raw), I2C_TIMEOUT_MS);
    }
    if (err != ESP_OK) {
        printf("{\"selftest\":\"sht40\",\"result\":\"fail\",\"reason\":\"%s\"}\n", esp_err_to_name(err));
        return;
    }
    if (crc8(raw, 2) != raw[2] || crc8(raw + 3, 2) != raw[5]) {
        printf("{\"selftest\":\"sht40\",\"result\":\"fail\",\"reason\":\"crc\"}\n");
        return;
    }
    const float temperature = -45.0f + 175.0f * ((raw[0] << 8) | raw[1]) / 65535.0f;
    const float humidity = -6.0f + 125.0f * ((raw[3] << 8) | raw[4]) / 65535.0f;
    printf("{\"selftest\":\"sht40\",\"result\":\"pass\",\"celsius\":%.2f,\"rh\":%.2f}\n", temperature, humidity);
}

void app_main(void)
{
    // Give the USB serial port time to enumerate before the first report.
    vTaskDelay(pdMS_TO_TICKS(REPORT_PERIOD_MS));
    report_lines();

    const i2c_master_bus_config_t bus_config = {
        .i2c_port = I2C_NUM_0,
        .sda_io_num = PIN_SDA,
        .scl_io_num = PIN_SCL,
        .clk_source = I2C_CLK_SRC_DEFAULT,
        .glitch_ignore_cnt = 7,
    };
    const i2c_device_config_t sensor_config = {
        .dev_addr_length = I2C_ADDR_BIT_LEN_7,
        .device_address = SHT40_ADDR,
        .scl_speed_hz = 100000,
    };
    i2c_master_bus_handle_t bus;
    i2c_master_dev_handle_t sensor;
    ESP_ERROR_CHECK(i2c_new_master_bus(&bus_config, &bus));
    ESP_ERROR_CHECK(i2c_master_bus_add_device(bus, &sensor_config, &sensor));

    // Repeated, so a serial monitor opened late still sees a full report.
    for (;;) {
        report_scan(bus);
        report_sensor(sensor);
        vTaskDelay(pdMS_TO_TICKS(REPORT_PERIOD_MS));
    }
}
