/** `import text from "./file?raw"`: build.ts makes a module with the text of the file. */
declare module "*?raw" {
    const text: string;
    export default text;
}

/** An SDK archive, as scripts/package-web-sdk.sh made it. */
interface SdkPin {
    target: string;
    file: string;
    bytes: number;
    sha256: string;
    archiveRoot: string;
}

/** `import pins from "…/index.json?pins"`: the SDKs that were there when build.ts ran. */
declare module "*?pins" {
    const pins: readonly SdkPin[];
    export default pins;
}
