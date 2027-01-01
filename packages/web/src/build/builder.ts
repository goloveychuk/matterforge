/**
 * Builds a device, in one of the two modes: in this tab (wasm-builder.ts) or on the server (server-builder.ts). Both run
 * crates/mf-build, and only differ in who runs the compiler and the linker.
 */

export type StepId = "runtime" | "bytecode" | "logic" | "sdk" | "link" | "image" | "send";
export const STEP_TITLES: Record<StepId, string> = {
    runtime: "Compile device.ts",
    bytecode: "Make the bytecode",
    logic: "Sign the logic",
    sdk: "Load the firmware SDK",
    link: "Link the firmware",
    image: "Make the image and the update",
    send: "Tell the board",
};
export type StepStatus = "running" | "done" | "failed";

export interface Step {
    step: StepId;
    status: StepStatus;
    detail?: string;
    ms?: number;
    /** 0..1 for a download. */
    progress?: number;
}

/** `Report` of crates/mf-build. */
export interface BuildReport {
    sdk: string;
    idfVersion: string;
    espMatterVersion: string;
    productId: number;
    clusters: string[];
    bytecodeBytes: number;
    logicBytes: number;
    logicSlotBytes: number;
    elfBytes: number;
    firmwareBytes: number;
    otaSlotBytes: number;
    flashCode: number;
    flashData: number;
    ramData: number;
    ramBss: number;
}

export interface BuiltFile {
    name: string;
    bytes: number;
    /** Where it goes in the flash, if it does. */
    offset?: number;
    data(): Promise<Uint8Array>;
}

export interface Built {
    /** Of the server. */
    id: number;
    report: BuildReport;
    files: BuiltFile[];
    totalMs: number;
}

/** Gets all steps so far, whenever one changes. */
export type ShowSteps = (steps: readonly Step[]) => void;

export function builtFile(built: Built | undefined, name: string): BuiltFile | undefined {
    return built?.files.find(file => file.name === name);
}
