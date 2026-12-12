import { evaluateDevice } from "./evaluate.ts";

export interface DslRequest {
    id: number;
    source: string;
}

const scope = self as unknown as {
    onmessage: ((ev: MessageEvent<DslRequest>) => void) | null;
    postMessage(message: unknown): void;
};

scope.onmessage = async ev => {
    const { id, source } = ev.data;
    scope.postMessage({ id, result: await evaluateDevice(source) });
};
