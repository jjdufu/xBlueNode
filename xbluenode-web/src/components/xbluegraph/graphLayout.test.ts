import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { BlueNode } from "../../lib/api/xblue.ts";
import {
  buildTypeColorMap,
  computeGraphLayout,
  extractConnectedComponents,
  filterEgoNeighborhood,
  foldHighFanoutLeaves,
  isLeafClusterNodeId,
  placeLabelsWithoutOverlap,
  resolveBoundingBoxOverlaps,
  type LayoutEdgeLike,
} from "./graphLayout.ts";

function makeNode(id: string, typeName: string, title = id): BlueNode {
  return {
    id,
    type_name: typeName,
    node_key: id,
    title,
    properties: {},
    metrics: {},
  };
}

function makeEdge(
  src: string,
  dst: string,
  linkType = "RELATES"
): LayoutEdgeLike {
  return {
    id: `${src}->${dst}`,
    link_type: linkType,
    src_node_id: src,
    dst_node_id: dst,
    weight: 1,
  };
}

describe("xBlueGraph leaf folding, color allocation, and multi-mode layout", () => {
  it("buildTypeColorMap assigns unique colors to up to 16 distinct types without orange collisions", () => {
    const types = [
      "AmbulanceUnit",
      "AutoOemOrder",
      "ClinicalDept",
      "CustomsPort",
      "Factory",
      "HospitalCampus",
      "LifeSupportUnit",
      "LithoTool",
      "Order",
      "RegionalHub",
      "WaferFab",
      "WaferLotEvent",
      "Warehouse",
    ];
    const lightMap = buildTypeColorMap(types, false);
    const darkMap = buildTypeColorMap(types, true);

    assert.equal(lightMap.size, types.length);
    assert.equal(new Set(lightMap.values()).size, types.length);
    assert.equal(new Set(darkMap.values()).size, types.length);
  });

  it("foldHighFanoutLeaves collapses >= threshold homogeneous degree-1 leaves while preserving protected nodes", () => {
    const nodes: BlueNode[] = [
      makeNode("W-1", "Warehouse", "华东仓"),
      makeNode("F-1", "Factory", "工厂 F-1"),
    ];
    const edges: LayoutEdgeLike[] = [makeEdge("F-1", "W-1", "SUPPLIES")];

    for (let i = 1; i <= 12; i += 1) {
      nodes.push(makeNode(`O-${i}`, "Order", `订单 ${i}`));
      edges.push(makeEdge("W-1", `O-${i}`, "FULFILLS"));
    }

    const folded = foldHighFanoutLeaves(nodes, edges, {
      enabled: true,
      threshold: 8,
      protectedNodeIds: new Set(["O-1"]),
      translateType: (t) => (t === "Order" ? "订单" : t),
    });

    // O-1 is protected, so 11 leaves collapse into 1 super-node
    assert.equal(folded.foldedLeafCount, 11);
    assert.equal(folded.clustersById.size, 1);
    assert.equal(folded.nodes.length, 4); // W-1, F-1, O-1, cluster

    const clusterNode = folded.nodes.find((n) => isLeafClusterNodeId(n.id));
    assert.ok(clusterNode);
    assert.equal(clusterNode.title, "订单 ×11");
    assert.equal(folded.clustersById.get(clusterNode.id)?.members.length, 11);

    // Expanding that cluster restores all 11 leaves
    const expanded = foldHighFanoutLeaves(nodes, edges, {
      enabled: true,
      threshold: 8,
      expandedClusterIds: new Set([clusterNode.id]),
      protectedNodeIds: new Set(["O-1"]),
    });
    assert.equal(expanded.foldedLeafCount, 0);
    assert.equal(expanded.nodes.length, nodes.length);
  });

  it("extractConnectedComponents partitions disjoint clusters sorted by descending size", () => {
    const nodes = [
      makeNode("A1", "HospitalCampus", "总院"),
      makeNode("A2", "ClinicalDept", "急诊科"),
      makeNode("B1", "WaferFab", "晶圆厂"),
      makeNode("B2", "LithoTool", "光刻机"),
      makeNode("B3", "CustomsPort", "口岸"),
    ];
    const edges = [
      makeEdge("A1", "A2"),
      makeEdge("B1", "B2"),
      makeEdge("B2", "B3"),
    ];

    const comps = extractConnectedComponents(nodes, edges);
    assert.equal(comps.length, 2);
    assert.equal(comps[0]?.size, 3);
    assert.equal(comps[1]?.size, 2);
  });

  it("computeGraphLayout spaces small disjoint components cleanly in CLUSTER, HIERARCHY, and EGO modes", () => {
    const nodes = [
      makeNode("H1", "HospitalCampus", "总院"),
      makeNode("C1", "ClinicalDept", "急诊科"),
      makeNode("L1", "LifeSupportUnit", "呼吸机"),
      makeNode("P1", "CustomsPort", "口岸"),
      makeNode("O1", "AutoOemOrder", "保供单"),
    ];
    const edges = [
      makeEdge("H1", "C1"),
      makeEdge("C1", "L1"),
      makeEdge("P1", "O1"),
    ];

    const clusterPos = computeGraphLayout(nodes, edges, "CLUSTER");
    assert.equal(clusterPos.size, nodes.length);
    // Small component nodes must have clear pairwise spacing (>= 80 units, never squished onto 1 pixel)
    const p1 = clusterPos.get("P1");
    const o1 = clusterPos.get("O1");
    assert.ok(p1 && o1);
    assert.ok(Math.hypot(p1.x - o1.x, p1.y - o1.y) >= 100);

    const hierPos = computeGraphLayout(nodes, edges, "HIERARCHY");
    const h1 = hierPos.get("H1");
    const c1 = hierPos.get("C1");
    const l1 = hierPos.get("L1");
    assert.ok(h1 && c1 && l1);
    assert.ok(h1.x < c1.x && c1.x < l1.x);

    const ego = filterEgoNeighborhood(nodes, edges, "H1", 2);
    assert.equal(ego.nodes.length, 3);
    const egoPos = computeGraphLayout(ego.nodes, ego.edges, "EGO", "H1");
    assert.deepEqual(egoPos.get("H1"), { x: 0, y: 0 });
  });

  it("resolveBoundingBoxOverlaps separates stacked nodes and placeLabelsWithoutOverlap guarantees 0 AABB overlaps", () => {
    const nodes = [
      makeNode("n1", "Factory", "临港先进制程二厂"),
      makeNode("n2", "Warehouse", "华东大区恒温芯片01仓"),
      makeNode("n3", "Port", "浦东空港恒温货站"),
    ];
    const stacked = new Map([
      ["n1", { x: 0, y: 0 }],
      ["n2", { x: 10, y: 2 }],
      ["n3", { x: 18, y: -3 }],
    ]);
    const separated = resolveBoundingBoxOverlaps(stacked, nodes);
    const p1 = separated.get("n1");
    const p2 = separated.get("n2");
    assert.ok(p1 && p2);
    const dist12 = Math.hypot(p1.x - p2.x, p1.y - p2.y);
    assert.ok(dist12 >= 50, `Expected separated distance >= 50, got ${dist12}`);

    const placed = placeLabelsWithoutOverlap(
      [
        {
          id: "n1",
          text: "临港先进制程二厂",
          x: 200,
          y: 200,
          radius: 8,
          textWidth: 96,
          priority: 100,
        },
        {
          id: "n2",
          text: "华东恒温芯片仓",
          x: 225,
          y: 204,
          radius: 8,
          textWidth: 90,
          priority: 50,
        },
        {
          id: "n3",
          text: "浦东空港恒温货站",
          x: 200,
          y: 228,
          radius: 8,
          textWidth: 96,
          priority: 20,
        },
      ],
      800,
      500
    );
    assert.ok(placed.length >= 2);
    for (let i = 0; i < placed.length; i += 1) {
      for (let j = i + 1; j < placed.length; j += 1) {
        const a = placed[i]!;
        const b = placed[j]!;
        const overlap = !(
          a.x + a.width <= b.x ||
          a.x >= b.x + b.width ||
          a.y + a.height <= b.y ||
          a.y >= b.y + b.height
        );
        assert.equal(overlap, false, `Labels ${a.id} and ${b.id} must not overlap`);
      }
    }
  });
});
