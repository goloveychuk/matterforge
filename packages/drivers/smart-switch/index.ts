import { defineModule, type GpioInBus, type GpioOutBus, type OnOffLightHandle } from "@matterforge/sdk";

export interface SmartSwitchOptions {
    /** Endpoint name (Matter NodeLabel), e.g. `"Floor Lamp"`. */
    name: string;
    /** Scope slug; defaults to `name` lowercased with spaces as `-`. */
    id?: string;
    /** Momentary push button to GND (internal pull-up). */
    buttonPin: number;
    /** Relay driver input; the firmware mirrors the OnOff attribute onto it. */
    relayPin: number;
    /** Active-low relay modules need `true`. */
    relayInverted?: boolean;
    /** Turns the light off this many minutes after it was turned on; 0 disables. */
    autoOffMinutes?: number;
}

export interface SmartSwitch {
    light: OnOffLightHandle;
    button: GpioInBus;
    relay: GpioOutBus;
}

function slugify(name: string) {
    return name
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-+|-+$/g, "");
}

/**
 * Wall switch room kit: a button toggles an On/Off light driving a relay, with an optional auto-off timer. Every
 * instance lives in its own `dev.scope()`, so a device can host several.
 */
export const smartSwitch = defineModule((dev, options: SmartSwitchOptions): SmartSwitch => {
    const autoOffMinutes = options.autoOffMinutes ?? 0;
    if (typeof autoOffMinutes !== "number" || autoOffMinutes < 0 || autoOffMinutes > 24 * 60) {
        throw new Error(`smartSwitch("${options.name}"): autoOffMinutes must be within 0..1440`);
    }
    return dev.scope(options.id ?? slugify(options.name), dev => {
        const button = dev.gpioIn({ pin: options.buttonPin, pull: "up", debounceMs: 30, label: "button" });
        const relay = dev.gpioOut({ pin: options.relayPin, inverted: options.relayInverted ?? false, label: "relay" });
        const light = dev.matter.onOffLight({ id: "light", name: options.name, output: relay });

        button.onClick({ light }, (_ctx, env, clicks) => {
            if (clicks >= 2) {
                env.light.setOn(true);
            } else {
                env.light.toggle();
            }
        });

        if (autoOffMinutes > 0) {
            light.onChange({ light, autoOffMs: Math.round(autoOffMinutes * 60_000) }, (ctx, env, on) => {
                ctx.clearTimer(ctx.state.timer);
                ctx.state.timer = on
                    ? ctx.after(env.autoOffMs, () => {
                          ctx.log("auto-off after " + env.autoOffMs / 60000 + " min");
                          env.light.setOn(false);
                      })
                    : null;
            });
        }

        return { light, button, relay };
    });
}, "smartSwitch");
