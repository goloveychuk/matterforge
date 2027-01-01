/** `import text from "./file?raw"`: build.ts makes a module with the text of the file. */
declare module "*?raw" {
    const text: string;
    export default text;
}
