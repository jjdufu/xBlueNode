import { useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import maplibregl from "maplibre-gl";
import "maplibre-gl/dist/maplibre-gl.css";
import { Hexagon, Loader2 } from "lucide-react";
import { useI18n } from "@/i18n";
import type { AggFn } from "@/lib/api/enums";
import {
  xblueApi,
  type GeoShapeDto,
  type H3CellBucket,
  type H3RollupResponse,
} from "@/lib/api/xblue";
import {
  xblueviewApi,
  type WidgetDataResponse,
  type WidgetRecord,
} from "@/lib/api/xblueview";
import { useTheme } from "@/lib/theme";
import { getChartSurfaceTokens } from "@/lib/chartTheme";
import { Badge, Select } from "@/components/ui/primitives";
import { buildColMap, parseNodesGeoData, readCellByName, type GeoNodePoint } from "./logic";
import {
  parseThresholds,
  readString,
  resolveThresholdColor,
  type SelectedNodeContext,
} from "./utils";

export interface MapWidgetProps {
  widget: WidgetRecord;
  data: WidgetDataResponse | null;
  isDark?: boolean;
  onSelectNode?: (node: SelectedNodeContext) => void;
  onCrossFilter?: (field: string, value: unknown) => void;
}

interface PolygonOverlayItem {
  id: string;
  label: string;
  kind: "geofence" | "hull";
  ring: Array<[number, number]>;
}

interface TrajectoryLineItem {
  id: string;
  label: string;
  coords: Array<[number, number]>;
  metricValue: number | null;
}

function isWebGlSupported(): boolean {
  if (typeof document === "undefined") return false;
  try {
    const canvas = document.createElement("canvas");
    return Boolean(canvas.getContext("webgl2") || canvas.getContext("webgl"));
  } catch {
    return false;
  }
}

function parseLineStringFromShape(raw: unknown): Array<[number, number]> | null {
  let obj: unknown = raw;
  if (typeof raw === "string" && raw.trim().startsWith("{")) {
    try {
      obj = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (
    typeof obj !== "object" ||
    obj === null ||
    (obj as { type?: unknown }).type !== "LineString"
  ) {
    return null;
  }
  const coords = (obj as { coordinates?: unknown }).coordinates;
  if (!Array.isArray(coords)) return null;
  const line: Array<[number, number]> = [];
  for (const pair of coords) {
    if (
      Array.isArray(pair) &&
      pair.length >= 2 &&
      typeof pair[0] === "number" &&
      typeof pair[1] === "number" &&
      Number.isFinite(pair[0]) &&
      Number.isFinite(pair[1])
    ) {
      line.push([pair[0], pair[1]]);
    }
  }
  return line.length >= 2 ? line : null;
}

function extractTrajectoryLines(
  options: Record<string, unknown> | undefined,
  data: WidgetDataResponse | null
): TrajectoryLineItem[] {
  const lines: TrajectoryLineItem[] = [];
  if (Array.isArray(options?.trajectories)) {
    options.trajectories.forEach((item, idx) => {
      const coords = parseLineStringFromShape(item);
      if (coords) {
        lines.push({
          id: `opt-traj-${idx}`,
          label: `Trajectory ${idx + 1}`,
          coords,
          metricValue: null,
        });
      }
    });
  }
  if (data && data.columns.length > 0) {
    const colMap = buildColMap(data);
    if (colMap.has("geo_shape")) {
      data.rows.forEach((row, idx) => {
        const shapeCell = readCellByName(row, colMap, "geo_shape");
        const coords = parseLineStringFromShape(shapeCell);
        if (coords) {
          const titleCell = readCellByName(row, colMap, "title");
          const metricCell = readCellByName(row, colMap, "metric_value");
          const mv =
            typeof metricCell === "number" && Number.isFinite(metricCell)
              ? metricCell
              : null;
          lines.push({
            id: `row-traj-${idx}`,
            label:
              typeof titleCell === "string"
                ? titleCell
                : `Route ${idx + 1}`,
            coords,
            metricValue: mv,
          });
        }
      });
    }
  }
  return lines;
}

function parseRingFromShape(raw: unknown): Array<[number, number]> | null {
  let obj: unknown = raw;
  if (typeof raw === "string" && raw.trim().startsWith("{")) {
    try {
      obj = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (
    typeof obj !== "object" ||
    obj === null ||
    (obj as { type?: unknown }).type !== "Polygon"
  ) {
    return null;
  }
  const coords = (obj as { coordinates?: unknown }).coordinates;
  if (!Array.isArray(coords) || !Array.isArray(coords[0])) return null;
  const ring: Array<[number, number]> = [];
  for (const pair of coords[0]) {
    if (
      Array.isArray(pair) &&
      pair.length >= 2 &&
      typeof pair[0] === "number" &&
      typeof pair[1] === "number" &&
      Number.isFinite(pair[0]) &&
      Number.isFinite(pair[1])
    ) {
      ring.push([pair[0], pair[1]]);
    }
  }
  return ring.length >= 4 ? ring : null;
}

function extractGeofencePolygons(
  options: Record<string, unknown> | undefined,
  data: WidgetDataResponse | null
): PolygonOverlayItem[] {
  const overlays: PolygonOverlayItem[] = [];
  if (options?.geofence_polygon) {
    const ring = parseRingFromShape(options.geofence_polygon);
    if (ring) {
      overlays.push({ id: "opt-geofence", label: "Geofence", kind: "geofence", ring });
    }
  }
  if (Array.isArray(options?.polygons)) {
    options.polygons.forEach((item, idx) => {
      const ring = parseRingFromShape(item);
      if (ring) {
        overlays.push({
          id: `opt-poly-${idx}`,
          label: `Polygon ${idx + 1}`,
          kind: "geofence",
          ring,
        });
      }
    });
  }
  if (data && data.columns.length > 0) {
    const colMap = buildColMap(data);
    if (colMap.has("geo_shape")) {
      data.rows.forEach((row, idx) => {
        const shapeCell = readCellByName(row, colMap, "geo_shape");
        const ring = parseRingFromShape(shapeCell);
        if (ring) {
          const titleCell = readCellByName(row, colMap, "title");
          overlays.push({
            id: `row-poly-${idx}`,
            label: typeof titleCell === "string" ? titleCell : `Zone ${idx + 1}`,
            kind: "geofence",
            ring,
          });
        }
      });
    }
  }
  return overlays;
}

function fallbackPlanarConvexHull(
  pts: ReadonlyArray<{ lng: number; lat: number }>
): Array<[number, number]> | null {
  if (pts.length < 3) return null;
  const sorted = [...pts].sort((a, b) =>
    a.lng !== b.lng ? a.lng - b.lng : a.lat - b.lat
  );
  const cross = (
    o: { lng: number; lat: number },
    a: { lng: number; lat: number },
    b: { lng: number; lat: number }
  ) => (a.lng - o.lng) * (b.lat - o.lat) - (a.lat - o.lat) * (b.lng - o.lng);

  const lower: Array<{ lng: number; lat: number }> = [];
  for (const p of sorted) {
    while (
      lower.length >= 2 &&
      cross(lower[lower.length - 2], lower[lower.length - 1], p) <= 0
    ) {
      lower.pop();
    }
    lower.push(p);
  }
  const upper: Array<{ lng: number; lat: number }> = [];
  for (let i = sorted.length - 1; i >= 0; i -= 1) {
    const p = sorted[i];
    while (
      upper.length >= 2 &&
      cross(upper[upper.length - 2], upper[upper.length - 1], p) <= 0
    ) {
      upper.pop();
    }
    upper.push(p);
  }
  lower.pop();
  upper.pop();
  const hull = [...lower, ...upper];
  if (hull.length < 3) return null;
  const ring: Array<[number, number]> = hull.map((p) => [p.lng, p.lat]);
  ring.push([hull[0].lng, hull[0].lat]);
  return ring;
}

const H3_RESOLUTIONS: readonly number[] = [5, 6, 7, 8, 9, 10];

interface H3MapFeature {
  type: "Feature";
  id: string;
  properties: {
    h3_index: string;
    node_count: number;
    metric_value: number | null;
    intensity: number;
  };
  geometry: {
    type: "Polygon";
    coordinates: Array<Array<[number, number]>>;
  };
}

interface H3MapFeatureCollection {
  type: "FeatureCollection";
  features: H3MapFeature[];
}

function isPlainRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function parseRingPairs(raw: unknown): Array<[number, number]> | null {
  if (!Array.isArray(raw)) return null;
  const ring: Array<[number, number]> = [];
  for (const pt of raw) {
    if (
      Array.isArray(pt) &&
      pt.length >= 2 &&
      typeof pt[0] === "number" &&
      typeof pt[1] === "number" &&
      Number.isFinite(pt[0]) &&
      Number.isFinite(pt[1])
    ) {
      ring.push([pt[0], pt[1]]);
    }
  }
  return ring.length >= 4 ? ring : null;
}

function buildH3FeatureCollection(
  resp: H3RollupResponse
): H3MapFeatureCollection {
  const buckets = Array.isArray(resp.buckets) ? resp.buckets : [];
  const rawFeatures =
    isPlainRecord(resp.geojson) && Array.isArray(resp.geojson.features)
      ? resp.geojson.features
      : [];

  const parsed: Array<{
    h3_index: string;
    node_count: number;
    metric_value: number | null;
    ring: Array<[number, number]>;
  }> = [];

  for (const feat of rawFeatures) {
    if (!isPlainRecord(feat) || !isPlainRecord(feat.geometry)) continue;
    if (feat.geometry.type !== "Polygon" || !Array.isArray(feat.geometry.coordinates)) {
      continue;
    }
    const ring = parseRingPairs(feat.geometry.coordinates[0]);
    if (!ring) continue;
    const props = isPlainRecord(feat.properties) ? feat.properties : {};
    const h3Idx =
      typeof props.h3_index === "string"
        ? props.h3_index
        : typeof feat.id === "string"
          ? feat.id
          : `cell-${parsed.length}`;
    const nodeCount =
      typeof props.node_count === "number" && Number.isFinite(props.node_count)
        ? props.node_count
        : 0;
    const metricVal =
      typeof props.metric_value === "number" &&
      Number.isFinite(props.metric_value)
        ? props.metric_value
        : null;
    parsed.push({
      h3_index: h3Idx,
      node_count: nodeCount,
      metric_value: metricVal,
      ring,
    });
  }

  if (parsed.length === 0 && buckets.length > 0) {
    for (const b of buckets) {
      const ring = parseRingPairs(b.boundary);
      if (!ring) continue;
      parsed.push({
        h3_index: b.h3_index,
        node_count: b.node_count,
        metric_value:
          typeof b.metric_value === "number" && Number.isFinite(b.metric_value)
            ? b.metric_value
            : null,
        ring,
      });
    }
  }

  const scores = parsed.map((p) => p.metric_value ?? p.node_count);
  const minScore = scores.length > 0 ? Math.min(...scores) : 0;
  const maxScore = scores.length > 0 ? Math.max(...scores) : 1;
  const span = maxScore > minScore ? maxScore - minScore : 1;

  return {
    type: "FeatureCollection",
    features: parsed.map((item) => {
      const rawScore = item.metric_value ?? item.node_count;
      const intensity =
        maxScore > minScore
          ? Math.max(0.15, Math.min(1, (rawScore - minScore) / span))
          : rawScore > 0
            ? 0.75
            : 0.2;
      return {
        type: "Feature",
        id: item.h3_index,
        properties: {
          h3_index: item.h3_index,
          node_count: item.node_count,
          metric_value: item.metric_value,
          intensity,
        },
        geometry: {
          type: "Polygon",
          coordinates: [item.ring],
        },
      };
    }),
  };
}

function parseAggFnOption(raw: string | undefined): AggFn | undefined {
  if (!raw) return undefined;
  const upper = raw.trim().toUpperCase();
  const allowed: readonly AggFn[] = [
    "SUM",
    "AVG",
    "COUNT",
    "COUNT_DISTINCT",
    "MIN",
    "MAX",
    "MEDIAN",
    "LAST",
  ];
  return allowed.find((item) => item === upper);
}

export function MapWidget({
  widget,
  data,
  isDark,
  onSelectNode,
  onCrossFilter,
}: MapWidgetProps) {
  const { tx, fmtNum } = useI18n();
  const { isDark: themeDark } = useTheme();
  const effectiveDark = isDark ?? themeDark;

  const echartsContainerRef = useRef<HTMLDivElement | null>(null);
  const echartsRef = useRef<echarts.ECharts | null>(null);
  const maplibreContainerRef = useRef<HTMLDivElement | null>(null);
  const maplibreRef = useRef<maplibregl.Map | null>(null);

  const [geoJsonReady, setGeoJsonReady] = useState<string | null>(null);
  const [showConvexHull, setShowConvexHull] = useState<boolean>(() =>
    Boolean(widget.options?.show_convex_hull)
  );
  const [hullShape, setHullShape] = useState<GeoShapeDto | null>(null);
  const [showH3Heatmap, setShowH3Heatmap] = useState<boolean>(() =>
    Boolean(widget.options?.show_h3_heatmap)
  );
  const [h3Resolution, setH3Resolution] = useState<number>(() => {
    const raw = widget.options?.h3_resolution;
    if (typeof raw === "number" && raw >= 5 && raw <= 10) {
      return Math.round(raw);
    }
    return 7;
  });
  const [h3RollupData, setH3RollupData] = useState<H3RollupResponse | null>(
    null
  );
  const [h3Loading, setH3Loading] = useState<boolean>(false);
  const [h3Error, setH3Error] = useState<string | null>(null);

  const envTileUrl =
    import.meta.env.AXPOINT_MAP_TILE_URL || import.meta.env.VITE_MAP_TILE_URL;
  const tileUrl =
    readString(widget.options, "tile_url") ??
    (envTileUrl && envTileUrl.trim().length > 0 ? envTileUrl.trim() : undefined);
  const geojsonAssetId = readString(widget.options, "geojson_asset_id");
  const useMaplibre = Boolean(tileUrl && isWebGlSupported());

  const thresholds = useMemo(
    () => parseThresholds(widget.options),
    [widget.options]
  );

  const { points, flyLines } = useMemo(
    () => parseNodesGeoData(data),
    [data]
  );

  const geofences = useMemo(
    () => extractGeofencePolygons(widget.options, data),
    [data, widget.options]
  );

  const trajectoryLines = useMemo(
    () => extractTrajectoryLines(widget.options, data),
    [data, widget.options]
  );

  const h3Subgraph = readString(widget.options, "subgraph");
  const h3TypeName =
    widget.data_source.kind === "NODES_GEO" &&
    Array.isArray(widget.data_source.type_names) &&
    widget.data_source.type_names.length === 1
      ? widget.data_source.type_names[0]
      : readString(widget.options, "type_name");
  const h3Metric =
    widget.data_source.kind === "NODES_GEO"
      ? (widget.data_source.color_metric ?? undefined)
      : readString(widget.options, "metric");
  const h3Agg = parseAggFnOption(readString(widget.options, "agg"));

  useEffect(() => {
    if (!showH3Heatmap) {
      setH3RollupData(null);
      setH3Error(null);
      setH3Loading(false);
      return;
    }
    let cancelled = false;
    setH3Loading(true);
    setH3Error(null);
    void (async () => {
      try {
        const res = await xblueApi.h3Rollup({
          ...(h3Subgraph ? { subgraph: h3Subgraph } : {}),
          ...(h3TypeName ? { type_name: h3TypeName } : {}),
          resolution: h3Resolution,
          ...(h3Metric ? { metric: h3Metric } : {}),
          ...(h3Agg ? { agg: h3Agg } : {}),
        });
        if (!cancelled) {
          setH3RollupData(res);
        }
      } catch (err) {
        if (!cancelled) {
          setH3Error(
            err instanceof Error ? err.message : tx("热力汇总失败", "H3 rollup failed")
          );
          setH3RollupData(null);
        }
      } finally {
        if (!cancelled) {
          setH3Loading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [h3Agg, h3Metric, h3Resolution, h3Subgraph, h3TypeName, showH3Heatmap, tx]);

  const h3FeatureCollection = useMemo<H3MapFeatureCollection | null>(() => {
    if (!showH3Heatmap || !h3RollupData) return null;
    return buildH3FeatureCollection(h3RollupData);
  }, [h3RollupData, showH3Heatmap]);

  const topH3Buckets = useMemo<H3CellBucket[]>(() => {
    if (!h3RollupData || !Array.isArray(h3RollupData.buckets)) return [];
    return [...h3RollupData.buckets]
      .sort(
        (a, b) =>
          (b.metric_value ?? b.node_count) - (a.metric_value ?? a.node_count)
      )
      .slice(0, 6);
  }, [h3RollupData]);

  useEffect(() => {
    if (!showConvexHull || points.length < 3) {
      setHullShape(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const resp = await xblueApi.computeConvexHull({
          points: points.map((p) => ({ lng: p.lng, lat: p.lat })),
        });
        if (!cancelled && resp.hull?.type === "Polygon") {
          setHullShape(resp.hull);
          return;
        }
      } catch {
        // Fallback to deterministic local planar convex hull when offline
      }
      if (!cancelled) {
        const ring = fallbackPlanarConvexHull(points);
        setHullShape(ring ? { type: "Polygon", coordinates: [ring] } : null);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [points, showConvexHull]);

  const polygonOverlays = useMemo<PolygonOverlayItem[]>(() => {
    const merged = [...geofences];
    if (hullShape?.type === "Polygon") {
      const ring = parseRingFromShape(hullShape);
      if (ring) {
        merged.push({
          id: "cluster-convex-hull",
          label: tx("凸包", "Hull"),
          kind: "hull",
          ring,
        });
      }
    }
    return merged;
  }, [geofences, hullShape, tx]);

  useEffect(() => {
    if (!geojsonAssetId || useMaplibre) {
      setGeoJsonReady(null);
      return;
    }
    let cancelled = false;
    let blobUrl: string | null = null;
    const loadGeo = async () => {
      try {
        blobUrl = await xblueviewApi.fetchAssetBlobUrl(geojsonAssetId);
        const resp = await fetch(blobUrl);
        const raw: unknown = await resp.json();
        if (cancelled) return;
        const mapName = `xv_geo_${geojsonAssetId}`;
        echarts.registerMap(
          mapName,
          raw as Parameters<typeof echarts.registerMap>[1]
        );
        setGeoJsonReady(mapName);
      } catch {
        if (!cancelled) setGeoJsonReady(null);
      } finally {
        if (blobUrl) URL.revokeObjectURL(blobUrl);
      }
    };
    void loadGeo();
    return () => {
      cancelled = true;
    };
  }, [geojsonAssetId, useMaplibre]);

  const selectRef = useRef(onSelectNode);
  const crossRef = useRef(onCrossFilter);
  useEffect(() => {
    selectRef.current = onSelectNode;
    crossRef.current = onCrossFilter;
  }, [onCrossFilter, onSelectNode]);

  // MapLibre mode when tile URL is configured and WebGL works
  useEffect(() => {
    if (!useMaplibre || !tileUrl) return;
    const el = maplibreContainerRef.current;
    if (!el) return;

    const first = points[0];
    const sources: Record<string, maplibregl.SourceSpecification> = {
      osm: {
        type: "raster",
        tiles: [tileUrl],
        tileSize: 256,
      },
    };
    const layers: maplibregl.LayerSpecification[] = [
      { id: "osm", type: "raster", source: "osm" },
    ];

    if (h3FeatureCollection && h3FeatureCollection.features.length > 0) {
      sources["xv-h3-heatmap"] = {
        type: "geojson",
        data: h3FeatureCollection,
      };
      layers.push(
        {
          id: "xv-h3-heatmap-fill",
          type: "fill",
          source: "xv-h3-heatmap",
          paint: {
            "fill-color": [
              "interpolate",
              ["linear"],
              ["get", "intensity"],
              0,
              effectiveDark ? "#1e3a8a" : "#dbeafe",
              0.5,
              effectiveDark ? "#2563eb" : "#60a5fa",
              1,
              effectiveDark ? "#60a5fa" : "#1d4ed8",
            ],
            "fill-opacity": 0.45,
          },
        },
        {
          id: "xv-h3-heatmap-line",
          type: "line",
          source: "xv-h3-heatmap",
          paint: {
            "line-color": effectiveDark ? "#60a5fa" : "#2563eb",
            "line-width": 1.25,
            "line-opacity": 0.8,
          },
        }
      );
    }

    if (polygonOverlays.length > 0) {
      sources["xv-polygons"] = {
        type: "geojson",
        data: {
          type: "FeatureCollection",
          features: polygonOverlays.map((poly, idx) => ({
            type: "Feature" as const,
            id: idx,
            properties: { label: poly.label, kind: poly.kind },
            geometry: {
              type: "Polygon" as const,
              coordinates: [poly.ring],
            },
          })),
        },
      };
      layers.push(
        {
          id: "xv-polygons-fill",
          type: "fill",
          source: "xv-polygons",
          paint: {
            "fill-color": effectiveDark ? "#38bdf8" : "#059669",
            "fill-opacity": 0.16,
          },
        },
        {
          id: "xv-polygons-outline",
          type: "line",
          source: "xv-polygons",
          paint: {
            "line-color": effectiveDark ? "#67e8f9" : "#059669",
            "line-width": 1.8,
            "line-dasharray": [3, 2],
          },
        }
      );
    }

    if (trajectoryLines.length > 0) {
      sources["xv-trajectories"] = {
        type: "geojson",
        data: {
          type: "FeatureCollection",
          features: trajectoryLines.map((traj, idx) => ({
            type: "Feature" as const,
            id: idx,
            properties: { label: traj.label, metric_value: traj.metricValue },
            geometry: {
              type: "LineString" as const,
              coordinates: traj.coords,
            },
          })),
        },
      };
      layers.push({
        id: "xv-trajectories-layer",
        type: "line",
        source: "xv-trajectories",
        paint: {
          "line-color": effectiveDark ? "#f59e0b" : "#d97706",
          "line-width": 2.4,
          "line-opacity": 0.88,
        },
      });
    }

    if (flyLines.length > 0) {
      sources["xv-fly-lines"] = {
        type: "geojson",
        data: {
          type: "FeatureCollection",
          features: flyLines.map((lk, idx) => ({
            type: "Feature" as const,
            id: idx,
            properties: {
              link_type: lk.linkType,
              weight: lk.weight,
            },
            geometry: {
              type: "LineString" as const,
              coordinates: [
                [lk.srcLng, lk.srcLat],
                [lk.dstLng, lk.dstLat],
              ],
            },
          })),
        },
      };
      layers.push({
        id: "xv-fly-lines-layer",
        type: "line",
        source: "xv-fly-lines",
        paint: {
          "line-color": effectiveDark ? "#3b82f6" : "#2563eb",
          "line-width": 2,
          "line-opacity": 0.85,
        },
      });
    }

    const map = new maplibregl.Map({
      container: el,
      style: {
        version: 8,
        sources,
        layers,
      },
      center: first ? [first.lng, first.lat] : [121.47, 31.23],
      zoom: 6,
    });
    maplibreRef.current = map;

    const markers: maplibregl.Marker[] = [];
    for (const pt of points) {
      const color = resolveThresholdColor(pt.metricValue, thresholds, "#2563eb");
      const markerEl = document.createElement("button");
      markerEl.type = "button";
      markerEl.title = `${pt.title}${pt.metricValue !== null ? `: ${pt.metricValue}` : ""}`;
      markerEl.style.width = "14px";
      markerEl.style.height = "14px";
      markerEl.style.borderRadius = "9999px";
      markerEl.style.backgroundColor = color;
      markerEl.style.border = "2px solid #ffffff";
      markerEl.style.cursor = "pointer";
      markerEl.onclick = () => {
        if (pt.nodeId && selectRef.current) {
          selectRef.current({
            nodeId: pt.nodeId,
            typeName: pt.typeName,
            nodeKey: pt.nodeKey,
            title: pt.title,
            metricValue: pt.metricValue,
          });
        }
        crossRef.current?.("node_key", pt.nodeKey);
      };
      const marker = new maplibregl.Marker({ element: markerEl })
        .setLngLat([pt.lng, pt.lat])
        .addTo(map);
      markers.push(marker);
    }

    return () => {
      for (const m of markers) {
        try {
          m.remove();
        } catch {
          // Ignore MapLibre marker cleanup race
        }
      }
      try {
        map.remove();
      } catch {
        // Ignore MapLibre WebGL unmount cleanup race
      }
      maplibreRef.current = null;
    };
  }, [
    effectiveDark,
    flyLines,
    h3FeatureCollection,
    points,
    polygonOverlays,
    thresholds,
    tileUrl,
    trajectoryLines,
    useMaplibre,
  ]);

  // ECharts Geo / Cartesian mode
  useEffect(() => {
    if (useMaplibre) return;
    const el = echartsContainerRef.current;
    if (!el) return;
    const chart = echarts.init(el, undefined, {
      width: el.clientWidth > 0 ? el.clientWidth : 320,
      height: el.clientHeight > 0 ? el.clientHeight : 180,
    });
    echartsRef.current = chart;

    chart.on("click", (params) => {
      if (typeof params.data === "object" && params.data !== null) {
        const rec = params.data as { node?: GeoNodePoint };
        if (rec.node) {
          if (rec.node.nodeId && selectRef.current) {
            selectRef.current({
              nodeId: rec.node.nodeId,
              typeName: rec.node.typeName,
              nodeKey: rec.node.nodeKey,
              title: rec.node.title,
              metricValue: rec.node.metricValue,
            });
          }
          crossRef.current?.("node_key", rec.node.nodeKey);
        }
      }
    });

    const ro = new ResizeObserver(() => {
      if (!chart.isDisposed() && el.clientWidth > 0 && el.clientHeight > 0) {
        try {
          chart.resize({ width: el.clientWidth, height: el.clientHeight });
        } catch {
          // Ignore ZRender motionBlur 0x0 back-buffer error during rapid grid resize
        }
      }
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      echartsRef.current = null;
      try {
        if (!chart.isDisposed()) {
          chart.dispose();
        }
      } catch {
        // Ignore ZRender motionBlur 0x0 back-buffer canvas InvalidStateError on unmount
      }
    };
  }, [useMaplibre]);

  useEffect(() => {
    const chart = echartsRef.current;
    if (!chart || chart.isDisposed() || useMaplibre) return;

    const surface = getChartSurfaceTokens(effectiveDark);
    const fg = surface.text;
    const muted = surface.subtext;
    const gridLine = surface.axisLine;
    const cardBg = surface.tooltipBg;
    const lineAccent = effectiveDark ? "#60a5fa" : "#2563eb";
    const polyStroke = effectiveDark ? "#67e8f9" : "#059669";

    const seriesData = points.map((pt) => ({
      name: pt.title,
      value: [pt.lng, pt.lat, pt.metricValue ?? 0],
      node: pt,
      itemStyle: {
        color: resolveThresholdColor(pt.metricValue, thresholds, "#2563eb"),
        borderColor: fg,
        borderWidth: 1.5,
      },
    }));

    const linesSeriesData = flyLines.map((lk) => ({
      name: lk.linkType,
      value: lk.weight,
      coords: [
        [lk.srcLng, lk.srcLat],
        [lk.dstLng, lk.dstLat],
      ] as [[number, number], [number, number]],
    }));

    const trajectorySeriesData = trajectoryLines.map((traj) => ({
      name: traj.label,
      value: traj.metricValue ?? 0,
      coords: traj.coords,
      lineStyle: {
        color: resolveThresholdColor(
          traj.metricValue,
          thresholds,
          effectiveDark ? "#f59e0b" : "#d97706"
        ),
        width: 2.2,
        opacity: 0.85,
      },
    }));

    if (geoJsonReady) {
      const geoSeries: echarts.SeriesOption[] = [
        {
          type: "effectScatter",
          coordinateSystem: "geo",
          symbolSize: 13,
          data: seriesData,
          label: {
            show: seriesData.length <= 30,
            formatter: "{b}",
            position: "right",
            color: fg,
            fontSize: 10,
          },
          labelLayout: {
            hideOverlap: true,
            moveOverlap: "shiftY",
          },
        },
      ];
      if (h3FeatureCollection && h3FeatureCollection.features.length > 0) {
        geoSeries.push({
          type: "lines",
          coordinateSystem: "geo",
          polyline: true,
          lineStyle: {
            color: lineAccent,
            width: 1.5,
            opacity: 0.78,
          },
          data: h3FeatureCollection.features.map((feat) => ({
            name: `${feat.properties.h3_index} (${feat.properties.node_count})`,
            coords: feat.geometry.coordinates[0] ?? [],
          })),
        });
      }
      if (polygonOverlays.length > 0) {
        geoSeries.push({
          type: "lines",
          coordinateSystem: "geo",
          polyline: true,
          lineStyle: {
            color: polyStroke,
            width: 1.8,
            type: "dashed",
            opacity: 0.85,
          },
          data: polygonOverlays.map((poly) => ({
            name: poly.label,
            coords: poly.ring,
          })),
        });
      }
      if (trajectorySeriesData.length > 0) {
        geoSeries.push({
          type: "lines",
          coordinateSystem: "geo",
          polyline: true,
          zlevel: 1,
          effect: { show: true, period: 5, trailLength: 0.15, symbolSize: 5 },
          data: trajectorySeriesData,
        });
      }
      if (linesSeriesData.length > 0) {
        geoSeries.push({
          type: "lines",
          coordinateSystem: "geo",
          zlevel: 1,
          effect: { show: true, period: 4, trailLength: 0.2, symbolSize: 5 },
          lineStyle: {
            color: lineAccent,
            width: 1.6,
            opacity: 0.75,
            curveness: 0.2,
          },
          data: linesSeriesData,
        });
      }
      chart.setOption(
        {
          animation: false,
          tooltip: {
            trigger: "item",
            backgroundColor: cardBg,
            borderColor: gridLine,
            textStyle: { color: fg, fontSize: 12 },
          },
          geo: {
            map: geoJsonReady,
            roam: true,
            itemStyle: {
              areaColor: effectiveDark ? "#141a25" : "#f4f4f5",
              borderColor: gridLine,
            },
            emphasis: {
              itemStyle: {
                areaColor: effectiveDark ? "#1e2738" : "#e4e4e7",
              },
            },
          },
          series: geoSeries,
        },
        true
      );
      return;
    }

    const polyCoords = polygonOverlays.flatMap((p) => p.ring);
    const h3Coords = (h3FeatureCollection?.features ?? []).flatMap(
      (f) => f.geometry.coordinates[0] ?? []
    );
    const trajCoords = trajectoryLines.flatMap((t) => t.coords);
    const lngs = [
      ...points.map((p) => p.lng),
      ...flyLines.flatMap((lk) => [lk.srcLng, lk.dstLng]),
      ...polyCoords.map((c) => c[0]),
      ...h3Coords.map((c) => c[0]),
      ...trajCoords.map((c) => c[0]),
    ];
    const lats = [
      ...points.map((p) => p.lat),
      ...flyLines.flatMap((lk) => [lk.srcLat, lk.dstLat]),
      ...polyCoords.map((c) => c[1]),
      ...h3Coords.map((c) => c[1]),
      ...trajCoords.map((c) => c[1]),
    ];
    const rawMinLng = lngs.length > 0 ? Math.min(...lngs) : 100;
    const rawMaxLng = lngs.length > 0 ? Math.max(...lngs) : 130;
    const rawMinLat = lats.length > 0 ? Math.min(...lats) : 20;
    const rawMaxLat = lats.length > 0 ? Math.max(...lats) : 45;
    const lngSpan = Math.max(0.8, rawMaxLng - rawMinLng);
    const latSpan = Math.max(0.8, rawMaxLat - rawMinLat);
    const minLng = Number((rawMinLng - lngSpan * 0.16).toFixed(2));
    const maxLng = Number((rawMaxLng + lngSpan * 0.26).toFixed(2));
    const minLat = Number((rawMinLat - latSpan * 0.18).toFixed(2));
    const maxLat = Number((rawMaxLat + latSpan * 0.18).toFixed(2));

    const cartesianSeries: echarts.SeriesOption[] = [];
    if (h3FeatureCollection && h3FeatureCollection.features.length > 0) {
      for (const feat of h3FeatureCollection.features) {
        const ring = feat.geometry.coordinates[0] ?? [];
        const alpha = Math.max(0.14, Math.min(0.45, feat.properties.intensity * 0.45));
        cartesianSeries.push({
          type: "line",
          name: `${feat.properties.h3_index} (${feat.properties.node_count})`,
          data: ring,
          showSymbol: false,
          lineStyle: {
            color: lineAccent,
            width: 1.2,
            opacity: 0.8,
          },
          areaStyle: {
            color: lineAccent,
            opacity: alpha,
          },
        });
      }
    }
    for (const poly of polygonOverlays) {
      cartesianSeries.push({
        type: "line",
        name: poly.label,
        data: poly.ring,
        showSymbol: false,
        lineStyle: {
          color: poly.kind === "hull" ? lineAccent : polyStroke,
          width: 1.6,
          type: poly.kind === "hull" ? "dashed" : "solid",
        },
        areaStyle: {
          color: poly.kind === "hull" ? lineAccent : polyStroke,
          opacity: 0.1,
        },
      });
    }

    cartesianSeries.push({
      type: "effectScatter",
      symbolSize: 13,
      data: seriesData,
      label: {
        show: seriesData.length <= 30,
        formatter: "{b}",
        position: "right",
        distance: 5,
        color: fg,
        fontSize: 10.5,
      },
      labelLayout: {
        hideOverlap: true,
        moveOverlap: "shiftY",
      },
    });

    if (trajectorySeriesData.length > 0) {
      cartesianSeries.push({
        type: "lines",
        coordinateSystem: "cartesian2d",
        polyline: true,
        zlevel: 1,
        effect: { show: true, period: 5, trailLength: 0.15, symbolSize: 5 },
        data: trajectorySeriesData,
      });
    }

    if (linesSeriesData.length > 0) {
      cartesianSeries.push({
        type: "lines",
        coordinateSystem: "cartesian2d",
        zlevel: 1,
        effect: { show: true, period: 4, trailLength: 0.2, symbolSize: 5 },
        lineStyle: {
          color: lineAccent,
          width: 1.6,
          opacity: 0.75,
          curveness: 0.2,
        },
        data: linesSeriesData,
      });
    }

    try {
      chart.setOption(
        {
          animation: false,
          tooltip: {
            trigger: "item",
            backgroundColor: cardBg,
            borderColor: gridLine,
            textStyle: { color: fg, fontSize: 12 },
            formatter: (params: unknown) => {
              const p = params as {
                data?: { node?: GeoNodePoint; name?: string; value?: unknown };
              };
              const node = p.data?.node;
              if (!node) {
                return p.data?.name ? `${p.data.name}` : "";
              }
              return `${node.title} (${node.nodeKey})<br/>${tx("坐标", "Coords")}: ${node.lng.toFixed(3)}, ${node.lat.toFixed(3)}${
                node.metricValue !== null
                  ? `<br/>${tx("指标", "Value")}: ${fmtNum(node.metricValue, 2)}`
                  : ""
              }`;
            },
          },
          grid: {
            top: 24,
            right: 28,
            bottom: 42,
            left: 56,
            containLabel: true,
          },
          xAxis: {
            type: "value",
            name: tx("经度 (Lng)", "Lng"),
            nameLocation: "middle",
            nameGap: 24,
            nameTextStyle: { color: muted, fontSize: 10 },
            min: minLng,
            max: maxLng,
            splitNumber: 4,
            axisLabel: { color: muted, fontSize: 10, hideOverlap: true },
            axisLine: { lineStyle: { color: gridLine } },
            splitLine: { lineStyle: { color: gridLine, type: "dashed" } },
          },
          yAxis: {
            type: "value",
            name: tx("纬度 (Lat)", "Lat"),
            nameLocation: "middle",
            nameGap: 38,
            nameTextStyle: { color: muted, fontSize: 10 },
            min: minLat,
            max: maxLat,
            splitNumber: 4,
            axisLabel: { color: muted, fontSize: 10, hideOverlap: true },
            axisLine: { lineStyle: { color: gridLine } },
            splitLine: { lineStyle: { color: gridLine, type: "dashed" } },
          },
          series: cartesianSeries,
        },
        true
      );
    } catch {
      // Ignore transient ZRender motionBlur drawImage error on hidden/0x0 canvas
    }
  }, [
    effectiveDark,
    flyLines,
    fmtNum,
    geoJsonReady,
    h3FeatureCollection,
    points,
    polygonOverlays,
    thresholds,
    trajectoryLines,
    tx,
    useMaplibre,
  ]);

  const maxBucketCount = useMemo(
    () => Math.max(1, ...topH3Buckets.map((b) => b.node_count)),
    [topH3Buckets]
  );

  return (
    <div className="h-full relative" data-testid={`widget-map-${widget.id}`}>
      <div className="absolute top-1.5 right-2 z-10 flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onClick={() => setShowH3Heatmap((prev) => !prev)}
          className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] cursor-pointer ${
            showH3Heatmap
              ? "border-xblue bg-xblue-soft text-xblue font-medium"
              : "border-border bg-background/90 text-muted-foreground hover:text-foreground"
          }`}
          data-testid="map-h3-heatmap-toggle"
        >
          {h3Loading ? (
            <Loader2 className="h-3 w-3 animate-spin" />
          ) : (
            <Hexagon className="h-3 w-3" />
          )}
          {tx("六边形热力", "H3 Heatmap")}
        </button>

        {showH3Heatmap && (
          <Select
            value={String(h3Resolution)}
            onChange={(e) => {
              const next = Number.parseInt(e.target.value, 10);
              if (Number.isFinite(next) && next >= 5 && next <= 10) {
                setH3Resolution(next);
              }
            }}
            className="h-6 w-20 px-1.5 text-[11px] font-mono-tech bg-background/95"
            aria-label={tx("六边形分辨率", "H3 Resolution")}
            data-testid="map-h3-resolution-select"
          >
            {H3_RESOLUTIONS.map((res) => (
              <option key={res} value={String(res)}>
                Res {res}
              </option>
            ))}
          </Select>
        )}

        {points.length >= 3 && (
          <button
            type="button"
            onClick={() => setShowConvexHull((prev) => !prev)}
            className={`rounded-md border px-2 py-0.5 text-[11px] cursor-pointer ${
              showConvexHull
                ? "border-xblue bg-xblue-soft text-xblue font-medium"
                : "border-border bg-background/90 text-muted-foreground hover:text-foreground"
            }`}
            data-testid="map-convex-hull-toggle"
          >
            {tx("凸包", "Hull")}
          </button>
        )}
      </div>

      {showH3Heatmap && (
        <div
          className="absolute left-2 bottom-2 z-10 max-w-[320px] rounded-md border border-border bg-card/95 backdrop-blur-xs px-2.5 py-1.5 text-[11px] shadow-sm space-y-1"
          data-testid="map-h3-summary"
        >
          <div className="flex flex-wrap items-center gap-1.5">
            <Hexagon className="h-3.5 w-3.5 text-xblue shrink-0" />
            <span className="font-semibold text-foreground">
              {tx("六边形热力汇总", "H3 Hex Summary")}
            </span>
            <Badge variant="outline" className="font-mono-tech">
              Res {h3RollupData?.resolution ?? h3Resolution}
            </Badge>
            {h3RollupData && (
              <>
                <Badge variant="xblue" className="font-mono-tech">
                  {tx("节点", "Nodes")} {fmtNum(h3RollupData.total_nodes, 0)}
                </Badge>
                <Badge variant="neutral" className="font-mono-tech">
                  {tx("分桶", "Cells")} {fmtNum(h3RollupData.buckets.length, 0)}
                </Badge>
              </>
            )}
          </div>
          {h3Error && (
            <div className="text-[10px] text-red-600 dark:text-red-400">
              {h3Error}
            </div>
          )}
          {!h3Error && topH3Buckets.length > 0 && (
            <div className="space-y-0.5">
              {topH3Buckets.slice(0, 4).map((bucket) => {
                const widthPct = Math.max(
                  10,
                  Math.round((bucket.node_count / maxBucketCount) * 100)
                );
                return (
                  <div
                    key={bucket.h3_index}
                    className="flex items-center gap-1.5 text-[10px] font-mono-tech"
                  >
                    <span className="w-24 truncate text-muted-foreground">
                      {bucket.h3_index}
                    </span>
                    <div className="flex-1 h-1.5 rounded-full bg-muted overflow-hidden">
                      <div
                        className="h-full bg-xblue rounded-full"
                        style={{ width: `${widthPct}%` }}
                      />
                    </div>
                    <span className="tabular-nums text-foreground">
                      {fmtNum(bucket.node_count, 0)}
                    </span>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}

      {useMaplibre ? (
        <div
          ref={maplibreContainerRef}
          className="h-full w-full min-h-[160px] rounded overflow-hidden"
        />
      ) : (
        <div ref={echartsContainerRef} className="h-full w-full min-h-[160px]" />
      )}
      {points.length === 0 &&
        flyLines.length === 0 &&
        polygonOverlays.length === 0 &&
        trajectoryLines.length === 0 &&
        (!h3FeatureCollection || h3FeatureCollection.features.length === 0) && (
        <div className="absolute inset-0 flex items-center justify-center pointer-events-none text-xs text-muted-foreground">
          {tx("暂无地理坐标节点", "No geo-located nodes")}
        </div>
      )}
    </div>
  );
}
