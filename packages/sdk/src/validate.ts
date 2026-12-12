/**
 * Matter 1.6.1 conformance of a DeviceBuildIR, judged by @matter/model's own device type validation
 * (`DeviceTypeConformance`, Matter Core §9.2) and cluster variance (illegal feature combinations).
 *
 * The model comes from the pre-bundled dist/matter-model.bundle.js, so this file runs unchanged in Node and in rquickjs.
 */

import {
    ClusterModel,
    ClusterVariance,
    DeviceTypeConformance,
    DeviceTypeValidationPass,
    Matter,
} from "../dist/matter-model.bundle.js";
import { CLUSTERS, isClusterSlug, type ClusterSlug } from "./clusters.ts";
import { deviceTypeById, type ImplicitCluster } from "./device-types.ts";
import type { DeviceBuildIR, EndpointIR } from "./ir.ts";

type Model = InstanceType<typeof ClusterModel>;

const ROOT_NODE_DEVICE_TYPE = 0x0016;

interface FactsEndpoint {
    ir?: EndpointIR;
    deviceTypeIds: number[];
    servers: Model[];
    parent?: FactsEndpoint;
    parts: FactsEndpoint[];
    label: string;
}

/** A feature of a cluster model, by its code (`LT`) and title (`Lighting`). */
interface FeatureInfo {
    code: string;
    title: string;
    conformance: string;
}

function featuresOf(cluster: Model): FeatureInfo[] {
    return cluster.features.map(f => ({ code: f.name, title: f.title ?? f.name, conformance: f.conformance.toString() }));
}

function hex(id: number) {
    return `0x${id.toString(16).padStart(4, "0")}`;
}

/** Clones a standard cluster with the given features (codes) marked supported. */
function clusterWithFeatures(name: string, codes: readonly string[]): Model {
    const base = Matter.clusters(name);
    if (!base) {
        throw new Error(`@matter/model has no cluster ${name}`);
    }
    const variant = base.clone();
    const selection: Record<string, boolean> = {};
    for (const code of codes) {
        selection[code] = true;
    }
    variant.supportedFeatures = selection;
    return variant;
}

/**
 * Returns one actionable message per problem; an empty array means every endpoint conforms to Matter 1.6.1.
 */
export function validateMatterIR(ir: Pick<DeviceBuildIR, "endpoints">): string[] {
    const issues: string[] = [];
    const root: FactsEndpoint = { deviceTypeIds: [ROOT_NODE_DEVICE_TYPE], servers: [], parts: [], label: "root node" };
    const checked: FactsEndpoint[] = [];

    for (const ep of ir.endpoints) {
        const label = `endpoint "${ep.slug}" (${ep.deviceTypeName} ${hex(ep.deviceTypeId)})`;
        const before = issues.length;
        const servers = clustersOf(ep, label, issues);
        if (issues.length > before || !servers) {
            continue;
        }
        const node: FactsEndpoint = { ir: ep, deviceTypeIds: [ep.deviceTypeId], servers, parent: root, parts: [], label };
        root.parts.push(node);
        checked.push(node);
    }

    // Base requires Descriptor.TagList on endpoints that share a device type with a sibling (Core §9.2, Duplicate)
    const counts = new Map<number, number>();
    for (const node of checked) {
        counts.set(node.deviceTypeIds[0], (counts.get(node.deviceTypeIds[0]) ?? 0) + 1);
    }
    for (const node of checked) {
        node.servers.unshift(clusterWithFeatures("Descriptor", (counts.get(node.deviceTypeIds[0]) ?? 0) > 1 ? ["TAGLIST"] : []));
    }

    const pass = new DeviceTypeValidationPass<FactsEndpoint>(
        {
            parentOf: e => e.parent,
            partsOf: e => e.parts,
            isPresent: () => true,
            deviceTypeIdsOf: e => e.deviceTypeIds,
            serverClustersOf: e => e.servers,
            clientClustersOf: () => [],
            // The esp_matter cluster wrappers create every element the cluster and device type mandate, so element-level
            // conformance is the firmware's guarantee; clusters and features are what the IR decides.
            elementsOf: (_e, cluster) => ({
                attributes: new Set(cluster.attributes.map(a => a.propertyName)),
                commands: new Set(cluster.commands.map(c => c.propertyName)),
                events: new Set(cluster.events.map(e => e.propertyName)),
            }),
            statedConditionsOf: () => [],
            nodeConditionsOf: () => [],
            describe: e => e.label,
        },
        Matter,
    );

    for (const node of checked) {
        for (const violation of DeviceTypeConformance.check(node, pass)) {
            issues.push(`${node.label}: ${violation.detail}${hintFor(violation.kind, violation.requirement)}`);
        }
    }
    return issues;
}

/** Resolves an IR endpoint's clusters to models with features, or records why it cannot. */
function clustersOf(ep: EndpointIR, label: string, issues: string[]): Model[] | undefined {
    const deviceType = Matter.deviceTypes(ep.deviceTypeId);
    if (!deviceType) {
        issues.push(`${label}: Matter 1.6.1 defines no device type ${hex(ep.deviceTypeId)}`);
        return undefined;
    }
    if (deviceType.name !== ep.deviceTypeName) {
        issues.push(`${label}: device type ${hex(ep.deviceTypeId)} is ${deviceType.name}, not ${ep.deviceTypeName}`);
    }
    const info = deviceTypeById(ep.deviceTypeId);
    if (!info) {
        issues.push(`${label}: ${deviceType.name} is not one of the v1 endpoint device types`);
        return undefined;
    }

    const servers: Model[] = info.implicit.map((c: ImplicitCluster) => clusterWithFeatures(c.name, c.features ?? []));
    const seen = new Set<string>();
    ep.clusters.forEach((slug, i) => {
        if (!isClusterSlug(slug)) {
            issues.push(`${label}: "${slug}" is not a v1 cluster; available: ${Object.keys(CLUSTERS).join(", ")}`);
            return;
        }
        if (seen.has(slug)) {
            issues.push(`${label}: cluster ${slug} is listed twice`);
            return;
        }
        seen.add(slug);
        if (ep.clusterIds[i] !== CLUSTERS[slug].id) {
            issues.push(`${label}: clusterIds[${i}] must be ${hex(CLUSTERS[slug].id)} for ${slug}`);
        }
        const codes = featureCodes(ep, slug, label, issues);
        if (codes) {
            servers.push(clusterWithFeatures(CLUSTERS[slug].matterName, codes));
        }
    });
    if (ep.clusterIds.length !== ep.clusters.length) {
        issues.push(`${label}: clusterIds must list one ID per cluster`);
    }
    for (const slug of Object.keys(ep.features)) {
        if (!seen.has(slug)) {
            issues.push(`${label}: features.${slug} is set but the endpoint has no ${slug} cluster`);
        }
    }
    return servers;
}

/** Maps the IR feature names of one cluster to codes and checks them against the cluster's conformance. */
function featureCodes(ep: EndpointIR, slug: ClusterSlug, label: string, issues: string[]): string[] | undefined {
    const { matterName } = CLUSTERS[slug];
    const cluster = Matter.clusters(matterName)!;
    const known = featuresOf(cluster);
    const requested = ep.features[slug] ?? [];
    const codes: string[] = [];
    let ok = true;

    for (const name of requested) {
        const feature = known.find(f => f.title === name || f.code === name);
        if (!feature) {
            issues.push(
                `${label}: ${matterName} has no feature "${name}"; features: ${known.map(f => `${f.title} (${f.code})`).join(", ") || "none"}`,
            );
            ok = false;
            continue;
        }
        if (codes.includes(feature.code)) {
            continue;
        }
        const conformance = feature.conformance;
        if (/^(?:D|X)\b/.test(conformance)) {
            issues.push(`${label}: ${matterName} feature ${feature.title} (${feature.code}) is ${conformance === "X" ? "disallowed" : "deprecated"} in Matter 1.6.1`);
            ok = false;
        } else if (/^P\b/.test(conformance)) {
            issues.push(`${label}: ${matterName} feature ${feature.title} (${feature.code}) is provisional in Matter 1.6.1 and cannot be certified`);
            ok = false;
        }
        codes.push(feature.code);
    }
    if (!ok) {
        return undefined;
    }

    const variance = ClusterVariance(cluster);
    const titleOf = (code: string) => known.find(f => f.code === code)?.title ?? code;
    for (const combination of variance.illegal) {
        const entries = Object.entries(combination);
        if (entries.every(([code, on]) => codes.includes(code) === on)) {
            const enabled = entries.filter(([, on]) => on).map(([code]) => titleOf(code));
            const disabled = entries.filter(([, on]) => !on).map(([code]) => titleOf(code));
            const reason = enabled.length
                ? `${enabled.join(" + ")}${disabled.length ? ` requires ${disabled.join(" or ")}` : " cannot be combined"}`
                : `needs at least one of ${disabled.join(", ")}`;
            issues.push(
                `${label}: ${matterName} features [${requested.join(", ")}] are an illegal combination (${reason}); see features.${slug}`,
            );
            return undefined;
        }
    }
    return codes;
}

function hintFor(kind: string, requirement: string): string {
    const [clusterName, code] = requirement.split(".");
    const slug = (Object.keys(CLUSTERS) as ClusterSlug[]).find(s => CLUSTERS[s].matterName === clusterName);
    if (kind === "missing" && slug && code) {
        const cluster = Matter.clusters(clusterName);
        const feature = cluster?.features.find(f => f.name === code);
        if (feature) {
            return ` — add "${feature.title ?? code}" to features.${slug}`;
        }
    }
    if (kind === "missing" && slug && !code) {
        return ` — add the ${slug} cluster`;
    }
    if (kind === "disallowed" && slug) {
        return code ? ` — remove it from features.${slug}` : ` — remove the ${slug} cluster`;
    }
    return "";
}

/** The bundled Matter 1.6.1 standard model. */
export { Matter };
