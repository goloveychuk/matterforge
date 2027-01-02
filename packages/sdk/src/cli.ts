// Prints the DeviceBuildIR of a device.ts: `node packages/sdk/src/cli.ts packages/sdk/examples/living-room.ts`
import { loadDevice } from "./node.ts";

const path = process.argv[2];
if (!path) {
    console.error("usage: node packages/sdk/src/cli.ts <device.ts>");
    process.exit(2);
}
try {
    const { ir, warnings } = await loadDevice(path);
    for (const warning of warnings) {
        console.error(`warning: ${warning}`);
    }
    console.log(JSON.stringify(ir, null, 2));
} catch (error) {
    console.error(error instanceof Error ? `${error.name}: ${error.message}` : error);
    process.exit(1);
}
