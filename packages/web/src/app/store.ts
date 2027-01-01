/** State outside of React: builds, flashing and polling go on whatever is on the screen. */

import { useSyncExternalStore } from "react";

export class Store<T extends object> {
    #state: T;
    readonly #listeners = new Set<() => void>();

    constructor(state: T) {
        this.#state = state;
    }

    get = (): T => this.#state;

    set = (patch: Partial<T>) => {
        this.#state = { ...this.#state, ...patch };
        for (const listener of [...this.#listeners]) {
            listener();
        }
    };

    subscribe = (listener: () => void) => {
        this.#listeners.add(listener);
        return () => void this.#listeners.delete(listener);
    };
}

/** `select` has to return the same value as long as the state is the same. */
export function useStore<T extends object, S>(store: Store<T>, select: (state: T) => S): S {
    return useSyncExternalStore(store.subscribe, () => select(store.get()));
}
