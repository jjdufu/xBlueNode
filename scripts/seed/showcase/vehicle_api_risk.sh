#!/usr/bin/env bash
# 16-API Auto-Finance / Commercial-Truck / NEV Battery Risk Full-Platform Showcase (100% Real Pipeline on `main`)
# No direct xb_nodes/xb_links SQL inserts: Upload -> Split (17 tables) -> Direct SQL Derived Views (7) ->
# Publish `main` Schema -> Real MAP_MATERIALIZE (6) -> Alert Rules -> Real GRAPH_AGGREGATE -> Algorithms ->
# L4 Certify -> Semantic Metrics -> Saved Queries -> Knowledge SOP -> Flow -> Simulation Sandbox -> Agents -> 2 Dashboards.
set -euo pipefail

_CALLER_CORE_BASE_URL="${CORE_BASE_URL:-}"
_CALLER_DEV_TOKEN="${AXPOINT_DEV_TOKEN:-}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
if [[ -f "$ROOT/.env.test" ]]; then
  # shellcheck disable=SC1091
  source "$ROOT/scripts/gate/lib.sh"
elif [[ -f "$ROOT/.env" ]]; then
  set -a
  # shellcheck disable=SC1091
  source "$ROOT/.env"
  set +a
fi

[[ -n "$_CALLER_CORE_BASE_URL" ]] && export CORE_BASE_URL="$_CALLER_CORE_BASE_URL"
[[ -n "$_CALLER_DEV_TOKEN" ]] && export AXPOINT_DEV_TOKEN="$_CALLER_DEV_TOKEN"

CORE_BASE_URL="${CORE_BASE_URL:-http://127.0.0.1:9995}"
: "${AXPOINT_DEV_TOKEN:?AXPOINT_DEV_TOKEN is required}"

PACK_DIR="$ROOT/templates/packs/vehicle_api_risk"
PY_BIN="$ROOT/axpoint-parser/.venv/bin/python"
[[ -x "$PY_BIN" ]] || PY_BIN="python3"

SEED_TMP=$(mktemp -d)
trap 'rm -rf "$SEED_TMP"' EXIT

api_ok() {
  local m=$1 p=$2 body=${3:-} raw code resp
  if [[ -n "$body" ]]; then
    raw=$(curl -sS -w '\n%{http_code}' -X "$m" \
      -H "Authorization: Bearer $AXPOINT_DEV_TOKEN" \
      -H "Accept: application/json" \
      -H "Content-Type: application/json" \
      "$CORE_BASE_URL$p" -d "$body")
  else
    raw=$(curl -sS -w '\n%{http_code}' -X "$m" \
      -H "Authorization: Bearer $AXPOINT_DEV_TOKEN" \
      -H "Accept: application/json" \
      "$CORE_BASE_URL$p")
  fi
  code="${raw##*$'\n'}"
  resp="${raw%$'\n'*}"
  if [[ ! "$code" =~ ^2[0-9][0-9]$ ]]; then
    echo "vehicle_api_risk.sh: HTTP ${code} on ${m} ${p}: ${resp}" >&2
    return 1
  fi
  printf '%s' "$resp"
}

api_try_get() {
  local p=$1 raw code resp
  raw=$(curl -sS -w '\n%{http_code}' -X GET \
    -H "Authorization: Bearer $AXPOINT_DEV_TOKEN" \
    -H "Accept: application/json" \
    "$CORE_BASE_URL$p")
  code="${raw##*$'\n'}"
  resp="${raw%$'\n'*}"
  if [[ "$code" == "404" ]]; then
    printf '{}'
    return 0
  fi
  if [[ ! "$code" =~ ^2[0-9][0-9]$ ]]; then
    echo "vehicle_api_risk.sh: HTTP ${code} on GET ${p}: ${resp}" >&2
    return 1
  fi
  printf '%s' "$resp"
}

echo "[1/9] Generating 16-API realistic gateway JSONL logs..."
"$PY_BIN" "$ROOT/axpoint-parser/scripts/gen_vehicle_api_logs.py" --out-dir "$SEED_TMP/logs" > "$SEED_TMP/gen_summary.json"
LOG_FILE="$SEED_TMP/logs/vehicle_gateway_api_logs.jsonl"
SAMPLE_FILE="$SEED_TMP/logs/sample_16_apis_32lines.jsonl"

echo "[2/9] Verifying dry-run split preview (/api/axhub/uploads/preview)..."
PREVIEW_RESP=$(curl -sS -w '\n%{http_code}' -X POST \
  -H "Authorization: Bearer $AXPOINT_DEV_TOKEN" \
  -F "file=@${SAMPLE_FILE};filename=sample_16_apis_32lines.jsonl" \
  -F "split_by=api_code" \
  -F "parse_nested_json=AUTO" \
  -F "json_explode=AUTO" \
  "$CORE_BASE_URL/api/axhub/uploads/preview")
PREVIEW_CODE="${PREVIEW_RESP##*$'\n'}"
PREVIEW_BODY="${PREVIEW_RESP%$'\n'*}"
if [[ ! "$PREVIEW_CODE" =~ ^2[0-9][0-9]$ ]]; then
  echo "vehicle_api_risk.sh: preview HTTP ${PREVIEW_CODE}: ${PREVIEW_BODY}" >&2
  exit 1
fi
PREVIEW_TBL_CNT=$(printf '%s' "$PREVIEW_BODY" | jq '.tables | length')
echo "  Dry-run preview split sample into ${PREVIEW_TBL_CNT} tables (expected 17)."
if [[ "$PREVIEW_TBL_CNT" -lt 17 ]]; then
  echo "vehicle_api_risk.sh: expected >=17 split tables in preview, got ${PREVIEW_TBL_CNT}" >&2
  exit 1
fi

echo "[3/9] Uploading full 8,326-line 16-API JSONL through real AxHub upload pipeline..."
UP_RESP=$(curl -sS -w '\n%{http_code}' -X POST \
  -H "Authorization: Bearer $AXPOINT_DEV_TOKEN" \
  -F "file=@${LOG_FILE};filename=vehicle_gateway_api_logs.jsonl" \
  -F "dataset_prefix=vr" \
  -F "split_by=api_code" \
  -F "parse_nested_json=AUTO" \
  -F "json_explode=AUTO" \
  -F "to_datasets=true" \
  -F "to_knowledge=false" \
  "$CORE_BASE_URL/api/axhub/uploads")
UP_CODE="${UP_RESP##*$'\n'}"
UP_BODY="${UP_RESP%$'\n'*}"
if [[ ! "$UP_CODE" =~ ^2[0-9][0-9]$ ]]; then
  echo "vehicle_api_risk.sh: upload HTTP ${UP_CODE}: ${UP_BODY}" >&2
  exit 1
fi
UPLOAD_ID=$(printf '%s' "$UP_BODY" | jq -r '.upload_id')
echo "  Upload ID=${UPLOAD_ID}; waiting for COMMITTED..."

ST=""
for _ in $(seq 1 90); do
  UP_STATE=$(api_ok GET "/api/axhub/uploads/${UPLOAD_ID}")
  ST=$(printf '%s' "$UP_STATE" | jq -r '.status')
  if [[ "$ST" == "COMMITTED" ]]; then
    DS_CNT=$(printf '%s' "$UP_STATE" | jq '.dataset_ids | length')
    echo "  Upload COMMITTED with ${DS_CNT} datasets!"
    break
  elif [[ "$ST" == "FAILED" ]]; then
    echo "vehicle_api_risk.sh: upload FAILED: ${UP_STATE}" >&2
    exit 1
  fi
  sleep 1
done
if [[ "$ST" != "COMMITTED" ]]; then
  echo "vehicle_api_risk.sh: upload timed out in state ${ST:-unknown}" >&2
  exit 1
fi

refresh_ds_map() {
  api_ok GET "/api/axhub/datasets?limit=200" > "$SEED_TMP/datasets.json"
}

get_ds_id() {
  local nm=$1
  jq -r --arg nm "$nm" '(if type == "array" then . else (.items // []) end) | map(select(.name == $nm))[0].id // empty' "$SEED_TMP/datasets.json"
}

wait_dataset_ready() {
  local ds_id=$1 ds_name=$2
  for _ in $(seq 1 60); do
    local d st rows
    d=$(api_ok GET "/api/axhub/datasets/${ds_id}")
    st=$(printf '%s' "$d" | jq -r '.status')
    rows=$(printf '%s' "$d" | jq -r '.row_count // 0')
    if [[ "$st" == "READY" ]]; then
      echo "  Derived dataset ${ds_name} READY (${rows} rows)"
      return 0
    elif [[ "$st" == "FAILED" ]]; then
      echo "vehicle_api_risk.sh: derived dataset ${ds_name} FAILED: ${d}" >&2
      return 1
    fi
    sleep 1
  done
  echo "vehicle_api_risk.sh: timeout waiting for ${ds_name}" >&2
  return 1
}

ensure_derived_view() {
  local target_name=$1 instruction=$2 sql_text=$3
  shift 3
  local src_names=("$@")

  refresh_ds_map
  local existing_id
  existing_id=$(get_ds_id "$target_name")
  if [[ -n "$existing_id" ]]; then
    local st
    st=$(api_ok GET "/api/axhub/datasets/${existing_id}" | jq -r '.status')
    if [[ "$st" == "READY" && "${SHOWCASE_FORCE_REBUILD:-0}" != "1" ]]; then
      echo "  Reusing existing READY derived view ${target_name}"
      return 0
    fi
    api_ok DELETE "/api/axhub/datasets/${existing_id}" >/dev/null
    refresh_ds_map
  fi

  local src_ids_json="[]"
  for sn in "${src_names[@]}"; do
    local sid
    sid=$(get_ds_id "$sn")
    if [[ -z "$sid" ]]; then
      echo "vehicle_api_risk.sh: missing source dataset '${sn}' for '${target_name}'" >&2
      exit 1
    fi
    src_ids_json=$(jq -nc --argjson arr "$src_ids_json" --arg id "$sid" '$arr + [$id]')
  done

  local draft_req draft_resp draft_id apply_resp new_ds_id
  draft_req=$(jq -nc \
    --arg instr "$instruction" \
    --arg sql "$sql_text" \
    --arg target "$target_name" \
    --argjson srcs "$src_ids_json" \
    '{instruction: $instr, sql_text: $sql, source_datasets: $srcs, target_dataset_name: $target}')
  draft_resp=$(api_ok POST /api/analytics/transform/draft "$draft_req")
  draft_id=$(printf '%s' "$draft_resp" | jq -r '.id')
  apply_resp=$(api_ok POST "/api/analytics/transform/${draft_id}/apply" '{}')
  new_ds_id=$(printf '%s' "$apply_resp" | jq -r '.dataset.id')
  wait_dataset_ready "$new_ds_id" "$target_name"
}

echo "[4/9] Creating & materializing 7 DuckDB DERIVED_VIEW wide tables (Direct SQL, Zero AI)..."

ensure_derived_view "vr_person_profile" "融合人像二要素、运营商三要素、犯罪记录与信用卡评分构建自然人宽表" \
'WITH face AS (
  SELECT "req_body.id_card" AS id_card,
         ARG_MAX("req_body.name", call_time) AS person_name,
         BOOL_AND(COALESCE(CAST("resp_body.matched" AS BOOLEAN), TRUE)) AS face_matched,
         MIN(CAST("resp_body.similarity_score" AS DOUBLE)) AS face_similarity
  FROM vr_face_id2_verify
  GROUP BY 1
),
carrier AS (
  SELECT "req_body.id_card" AS id_card,
         ARG_MAX("req_body.mobile", call_time) AS mobile,
         ARG_MAX("resp_body.carrier", call_time) AS carrier,
         BOOL_AND(COALESCE(CAST("resp_body.matched" AS BOOLEAN), TRUE)) AS carrier_matched,
         MIN(CAST("resp_body.online_months" AS DOUBLE)) AS online_months
  FROM vr_carrier_3factor
  GROUP BY 1
),
crim AS (
  SELECT "req_body.id_card" AS id_card,
         BOOL_OR(COALESCE(CAST("resp_body.has_criminal_record" AS BOOLEAN), FALSE)) AS has_criminal_record
  FROM vr_criminal_record_check
  GROUP BY 1
),
credit AS (
  SELECT "req_body.id_card" AS id_card,
         ARG_MAX(CAST("resp_body.credit_score" AS DOUBLE), call_time) AS credit_score,
         ARG_MAX("resp_body.grade", call_time) AS credit_grade,
         MAX(CAST("resp_body.overdue_90d_cnt_2y" AS DOUBLE)) AS overdue_90d_cnt_2y
  FROM vr_credit_card_score
  GROUP BY 1
),
phone_ring AS (
  SELECT mobile, COUNT(DISTINCT id_card) AS shared_phone_cnt
  FROM carrier
  GROUP BY 1
)
SELECT f.id_card,
       f.person_name,
       c.mobile,
       c.carrier,
       CASE WHEN f.face_matched THEN '\''MATCHED'\'' ELSE '\''FAILED'\'' END AS face_status,
       CASE WHEN c.carrier_matched THEN '\''MATCHED'\'' ELSE '\''MISMATCH'\'' END AS carrier_status,
       CASE WHEN cr.has_criminal_record THEN '\''HIT'\'' ELSE '\''CLEAR'\'' END AS criminal_flag,
       cs.credit_grade,
       ROUND(f.face_similarity, 4) AS face_similarity,
       cs.credit_score,
       CAST(COALESCE(pr.shared_phone_cnt, 1) AS DOUBLE) AS shared_phone_cnt,
       CAST(
         (CASE WHEN NOT f.face_matched THEN 32 ELSE 0 END)
         + (CASE WHEN NOT c.carrier_matched THEN 18 ELSE 0 END)
         + (CASE WHEN cr.has_criminal_record THEN 40 ELSE 0 END)
         + (CASE WHEN cs.credit_score < 580 THEN 22 ELSE 0 END)
         + (CASE WHEN COALESCE(pr.shared_phone_cnt, 1) >= 3 THEN 20 ELSE 0 END)
       AS DOUBLE) AS person_risk_score
FROM face f
LEFT JOIN carrier c ON f.id_card = c.id_card
LEFT JOIN crim cr ON f.id_card = cr.id_card
LEFT JOIN credit cs ON f.id_card = cs.id_card
LEFT JOIN phone_ring pr ON c.mobile = pr.mobile' \
  vr_face_id2_verify vr_carrier_3factor vr_criminal_record_check vr_credit_card_score

ensure_derived_view "vr_enterprise_profile" "聚合工商四要素核验构建物流车队企业画像表" \
'SELECT "req_body.uscc" AS uscc,
        ARG_MAX("req_body.company_name", call_time) AS company_name,
        ARG_MAX("req_body.legal_name", call_time) AS legal_name,
        ARG_MAX("req_body.legal_id_card", call_time) AS legal_id_card,
        ARG_MAX("resp_body.biz_status", call_time) AS biz_status,
        CASE WHEN BOOL_AND(COALESCE(CAST("resp_body.matched" AS BOOLEAN), TRUE)) THEN '\''MATCHED'\'' ELSE '\''MISMATCH'\'' END AS verify_status,
        MAX(CAST("resp_body.reg_capital_wan" AS DOUBLE)) AS reg_capital_wan,
        CAST(CASE WHEN BOOL_AND(COALESCE(CAST("resp_body.matched" AS BOOLEAN), TRUE)) THEN 0.0 ELSE 1.0 END AS DOUBLE) AS mismatch_flag
FROM vr_enterprise_4factor
GROUP BY 1' \
  vr_enterprise_4factor

ensure_derived_view "vr_truck_trajectory_geo" "将货车GPS打点聚合为GeoJSON LineString轨迹与越界/离线特征" \
'WITH pts AS (
  SELECT "req_body.vin" AS vin,
         "req_body.plate_no" AS plate_no,
         "req_body.device_id" AS device_id,
         call_time,
         CAST("resp_body.lng" AS DOUBLE) AS lng,
         CAST("resp_body.lat" AS DOUBLE) AS lat,
         CAST("resp_body.speed_kmh" AS DOUBLE) AS speed_kmh,
         CAST("resp_body.mileage_km" AS DOUBLE) AS mileage_km,
         "resp_body.signal_status" AS signal_status,
         ROW_NUMBER() OVER (PARTITION BY "req_body.vin" ORDER BY call_time) AS rn
  FROM vr_truck_gps_track_point
  WHERE "resp_body.lng" IS NOT NULL AND "resp_body.lat" IS NOT NULL
),
lines AS (
  SELECT vin,
         json_object(
           '\''type'\'', '\''LineString'\'',
           '\''coordinates'\'', list([lng, lat] ORDER BY call_time)
         )::VARCHAR AS trajectory_geojson
  FROM pts
  WHERE rn % 5 = 1
  GROUP BY vin
  HAVING COUNT(*) >= 2
)
SELECT p.vin,
       ARG_MAX(p.plate_no, p.call_time) AS plate_no,
       ARG_MAX(p.device_id, p.call_time) AS device_id,
       MAX(p.call_time) AS last_gps_time,
       ARG_MAX(p.lng, p.call_time) AS last_lng,
       ARG_MAX(p.lat, p.call_time) AS last_lat,
       ROUND(AVG(p.speed_kmh), 1) AS avg_speed_kmh,
       ROUND(MAX(p.mileage_km), 1) AS latest_mileage_km,
       CAST(COUNT(*) AS DOUBLE) AS gps_point_cnt,
       CAST(SUM(CASE WHEN p.lng < 118.5 OR p.lng > 122.0 OR p.lat < 30.0 OR p.lat > 32.5 THEN 1 ELSE 0 END) AS DOUBLE) AS geofence_breach_pts,
       CAST(SUM(CASE WHEN p.signal_status = '\''OFFLINE_ALERT'\'' THEN 1 ELSE 0 END) AS DOUBLE) AS offline_alert_cnt,
       l.trajectory_geojson
FROM pts p
LEFT JOIN lines l ON p.vin = l.vin
GROUP BY p.vin, l.trajectory_geojson' \
  vr_truck_gps_track_point

ensure_derived_view "vr_vehicle_profile" "融合车五项、抵押、营运、投保出险与货车轨迹构建车辆资产宽表" \
'WITH v5 AS (
  SELECT "req_body.vin" AS vin,
         ARG_MAX("req_body.plate_no", call_time) AS plate_no,
         ARG_MAX("resp_body.brand_model", call_time) AS brand_model,
         ARG_MAX("resp_body.vehicle_category", call_time) AS vehicle_category,
         ARG_MAX(biz_order_no, call_time) AS latest_order_no
  FROM vr_vehicle_5items
  GROUP BY 1
),
ent_map AS (
  SELECT biz_order_no, ARG_MAX("req_body.uscc", call_time) AS uscc
  FROM vr_enterprise_4factor
  GROUP BY 1
),
mort AS (
  SELECT "req_body.vin" AS vin,
         MAX(CAST("resp_body.mortgage_count" AS DOUBLE)) AS mortgage_count,
         ARG_MAX("resp_body.mortgage_status", call_time) AS mortgage_status
  FROM vr_vehicle_mortgage_status
  GROUP BY 1
),
comm AS (
  SELECT "req_body.vin" AS vin,
         ARG_MAX("resp_body.use_nature", call_time) AS use_nature,
         BOOL_OR(COALESCE(CAST("resp_body.usage_conflict" AS BOOLEAN), FALSE)) AS usage_conflict
  FROM vr_commercial_vehicle_check
  GROUP BY 1
),
ins AS (
  SELECT "req_body.vin" AS vin,
         COALESCE(ARG_MAX("resp_body.insurer", call_time), '\''UNINSURED'\'') AS insurer,
         BOOL_AND(COALESCE(CAST("resp_body.is_insured" AS BOOLEAN), TRUE)) AS is_insured
  FROM vr_vehicle_insurance_status
  GROUP BY 1
),
clm AS (
  SELECT "req_body.vin" AS vin,
         MAX(CAST("resp_body.claim_count_3y" AS DOUBLE)) AS claim_count_3y,
         MAX(CAST("resp_body.total_payout_yuan" AS DOUBLE)) AS total_payout_yuan
  FROM vr_vehicle_claim_history
  GROUP BY 1
)
SELECT v5.vin,
       v5.plate_no,
       v5.brand_model,
       v5.vehicle_category,
       COALESCE(m.mortgage_status, '\''UNENCUMBERED'\'') AS mortgage_status,
       COALESCE(cm.use_nature, '\''NON_OPERATING'\'') AS use_nature,
       COALESCE(ins.insurer, '\''UNINSURED'\'') AS insurer,
       em.uscc,
       COALESCE(m.mortgage_count, 0.0) AS mortgage_count,
       COALESCE(cl.claim_count_3y, 0.0) AS claim_count_3y,
       COALESCE(cl.total_payout_yuan, 0.0) AS total_payout_yuan,
       COALESCE(tr.geofence_breach_pts, 0.0) AS geofence_breach_pts,
       COALESCE(tr.offline_alert_cnt, 0.0) AS offline_alert_cnt,
       COALESCE(tr.last_lng,
         CASE SUBSTRING(v5.plate_no, 1, 1)
           WHEN '\''沪'\'' THEN 121.47
           WHEN '\''苏'\'' THEN 120.62
           WHEN '\''浙'\'' THEN 120.15
           WHEN '\''粤'\'' THEN 114.06
           WHEN '\''皖'\'' THEN 117.28
           WHEN '\''鲁'\'' THEN 120.38
           WHEN '\''鄂'\'' THEN 114.30
           ELSE 104.07
         END
       ) AS last_lng,
       COALESCE(tr.last_lat,
         CASE SUBSTRING(v5.plate_no, 1, 1)
           WHEN '\''沪'\'' THEN 31.23
           WHEN '\''苏'\'' THEN 31.30
           WHEN '\''浙'\'' THEN 30.28
           WHEN '\''粤'\'' THEN 22.54
           WHEN '\''皖'\'' THEN 31.86
           WHEN '\''鲁'\'' THEN 36.07
           WHEN '\''鄂'\'' THEN 30.59
           ELSE 30.67
         END
       ) AS last_lat,
       tr.trajectory_geojson
FROM v5
LEFT JOIN ent_map em ON v5.latest_order_no = em.biz_order_no
LEFT JOIN mort m ON v5.vin = m.vin
LEFT JOIN comm cm ON v5.vin = cm.vin
LEFT JOIN ins ON v5.vin = ins.vin
LEFT JOIN clm cl ON v5.vin = cl.vin
LEFT JOIN vr_truck_trajectory_geo tr ON v5.vin = tr.vin' \
  vr_vehicle_5items vr_enterprise_4factor vr_vehicle_mortgage_status vr_commercial_vehicle_check vr_vehicle_insurance_status vr_vehicle_claim_history vr_truck_trajectory_geo

ensure_derived_view "vr_battery_series" "融合电池实时工况与健康档案保留多期SOH衰减时序" \
'WITH rt AS (
  SELECT "req_body.vin" AS vin,
         "req_body.battery_code" AS battery_code,
         date_trunc('\''day'\'', CAST(call_time AS TIMESTAMP)) AS snap_day,
         MAX(call_time) AS snap_time,
         AVG(CAST("resp_body.max_temp_c" AS DOUBLE)) AS max_temp_c,
         MAX(CAST("resp_body.cell_diff_mv" AS DOUBLE)) AS cell_diff_mv,
         ARG_MAX("resp_body.bms_fault_code", call_time) AS bms_fault_code
  FROM vr_battery_realtime_status
  GROUP BY 1, 2, 3
),
hl AS (
  SELECT "req_body.vin" AS vin,
         "req_body.battery_code" AS battery_code,
         date_trunc('\''day'\'', CAST(call_time AS TIMESTAMP)) AS snap_day,
         AVG(CAST("resp_body.soh_pct" AS DOUBLE)) AS soh_pct,
         MAX(CAST("resp_body.cycle_count" AS DOUBLE)) AS cycle_count,
         MAX(CAST("resp_body.thermal_alerts_90d" AS DOUBLE)) AS thermal_alerts_90d,
         ARG_MAX("resp_body.health_grade", call_time) AS health_grade
  FROM vr_battery_health_archive
  GROUP BY 1, 2, 3
)
SELECT hl.battery_code,
       hl.vin,
       COALESCE(rt.snap_time, CAST(hl.snap_day AS TIMESTAMPTZ)) AS snap_time,
       hl.health_grade,
       COALESCE(rt.bms_fault_code, '\''OK'\'') AS bms_fault_code,
       ROUND(hl.soh_pct, 2) AS soh_pct,
       hl.cycle_count,
       ROUND(COALESCE(rt.max_temp_c, 32.0), 1) AS max_temp_c,
       COALESCE(rt.cell_diff_mv, 18.0) AS cell_diff_mv,
       hl.thermal_alerts_90d
FROM hl
LEFT JOIN rt ON hl.vin = rt.vin AND hl.battery_code = rt.battery_code AND hl.snap_day = rt.snap_day' \
  vr_battery_realtime_status vr_battery_health_archive

ensure_derived_view "vr_order_risk_summary" "汇总单笔车贷工单16类接口风险评分、成本与拦截建议" \
'WITH env AS (
  SELECT biz_order_no,
         ARG_MAX(channel, call_time) AS channel,
         MIN(call_time) AS order_time,
         COUNT(*) AS api_call_cnt,
         ROUND(SUM(CAST(cost_fen AS DOUBLE)) / 100.0, 2) AS api_cost_yuan
  FROM vr_envelope
  WHERE biz_order_no IS NOT NULL
  GROUP BY 1
),
f AS (
  SELECT biz_order_no,
         ARG_MAX("req_body.id_card", call_time) AS id_card,
         BOOL_AND(COALESCE(CAST("resp_body.matched" AS BOOLEAN), TRUE)) AS face_ok
  FROM vr_face_id2_verify GROUP BY 1
),
cr AS (
  SELECT biz_order_no,
         BOOL_OR(COALESCE(CAST("resp_body.has_criminal_record" AS BOOLEAN), FALSE)) AS has_crim
  FROM vr_criminal_record_check GROUP BY 1
),
cs AS (
  SELECT biz_order_no,
         MIN(CAST("resp_body.credit_score" AS DOUBLE)) AS credit_score
  FROM vr_credit_card_score GROUP BY 1
),
e AS (
  SELECT biz_order_no,
         ARG_MAX("req_body.uscc", call_time) AS uscc,
         BOOL_AND(COALESCE(CAST("resp_body.matched" AS BOOLEAN), TRUE)) AS ent_ok
  FROM vr_enterprise_4factor GROUP BY 1
),
v AS (
  SELECT biz_order_no,
         ARG_MAX("req_body.vin", call_time) AS vin,
         ARG_MAX("req_body.plate_no", call_time) AS plate_no
  FROM vr_vehicle_5items GROUP BY 1
),
vp AS (
  SELECT biz_order_no,
         BOOL_AND(COALESCE(CAST("resp_body.is_consistent" AS BOOLEAN), TRUE)) AS vp_ok
  FROM vr_vin_plate_consistency GROUP BY 1
),
v3 AS (
  SELECT biz_order_no,
         BOOL_AND(COALESCE(CAST("resp_body.is_consistent" AS BOOLEAN), TRUE)) AS v3_ok
  FROM vr_vehicle_3factor_verify GROUP BY 1
),
m AS (
  SELECT biz_order_no,
         BOOL_OR(COALESCE(CAST("resp_body.is_mortgaged" AS BOOLEAN), FALSE)) AS is_mort
  FROM vr_vehicle_mortgage_status GROUP BY 1
),
cm AS (
  SELECT biz_order_no,
         BOOL_OR(COALESCE(CAST("resp_body.usage_conflict" AS BOOLEAN), FALSE)) AS usage_conflict
  FROM vr_commercial_vehicle_check GROUP BY 1
),
ins AS (
  SELECT biz_order_no,
         BOOL_AND(COALESCE(CAST("resp_body.is_insured" AS BOOLEAN), TRUE)) AS is_insured
  FROM vr_vehicle_insurance_status GROUP BY 1
),
iid AS (
  SELECT biz_order_no,
         BOOL_AND(COALESCE(CAST("resp_body.is_consistent" AS BOOLEAN), TRUE)) AS iid_ok
  FROM vr_insured_id_consistency GROUP BY 1
),
clm AS (
  SELECT biz_order_no,
         MAX(CAST("resp_body.claim_count_3y" AS DOUBLE)) AS claim_cnt
  FROM vr_vehicle_claim_history GROUP BY 1
),
scored AS (
  SELECT env.biz_order_no,
         env.channel,
         env.order_time,
         env.api_cost_yuan,
         f.id_card,
         e.uscc,
         v.vin,
         v.plate_no,
         CAST(
           (CASE WHEN NOT COALESCE(f.face_ok, TRUE) THEN 1 ELSE 0 END)
           + (CASE WHEN COALESCE(cr.has_crim, FALSE) THEN 1 ELSE 0 END)
           + (CASE WHEN COALESCE(cs.credit_score, 700) < 580 THEN 1 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(e.ent_ok, TRUE) THEN 1 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(vp.vp_ok, TRUE) THEN 1 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(v3.v3_ok, TRUE) THEN 1 ELSE 0 END)
           + (CASE WHEN COALESCE(m.is_mort, FALSE) THEN 1 ELSE 0 END)
           + (CASE WHEN COALESCE(cm.usage_conflict, FALSE) THEN 1 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(ins.is_insured, TRUE) THEN 1 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(iid.iid_ok, TRUE) THEN 1 ELSE 0 END)
           + (CASE WHEN COALESCE(clm.claim_cnt, 0) >= 3 THEN 1 ELSE 0 END)
         AS DOUBLE) AS risk_flag_count,
         LEAST(100.0, CAST(
           (CASE WHEN NOT COALESCE(f.face_ok, TRUE) THEN 35 ELSE 0 END)
           + (CASE WHEN COALESCE(cr.has_crim, FALSE) THEN 40 ELSE 0 END)
           + (CASE WHEN COALESCE(cs.credit_score, 700) < 580 THEN 20 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(e.ent_ok, TRUE) THEN 25 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(vp.vp_ok, TRUE) THEN 30 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(v3.v3_ok, TRUE) THEN 25 ELSE 0 END)
           + (CASE WHEN COALESCE(m.is_mort, FALSE) THEN 35 ELSE 0 END)
           + (CASE WHEN COALESCE(cm.usage_conflict, FALSE) THEN 25 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(ins.is_insured, TRUE) THEN 18 ELSE 0 END)
           + (CASE WHEN NOT COALESCE(iid.iid_ok, TRUE) THEN 20 ELSE 0 END)
           + (CASE WHEN COALESCE(clm.claim_cnt, 0) >= 3 THEN 20 ELSE 0 END)
         AS DOUBLE)) AS order_risk_score
  FROM env
  LEFT JOIN f ON env.biz_order_no = f.biz_order_no
  LEFT JOIN cr ON env.biz_order_no = cr.biz_order_no
  LEFT JOIN cs ON env.biz_order_no = cs.biz_order_no
  LEFT JOIN e ON env.biz_order_no = e.biz_order_no
  LEFT JOIN v ON env.biz_order_no = v.biz_order_no
  LEFT JOIN vp ON env.biz_order_no = vp.biz_order_no
  LEFT JOIN v3 ON env.biz_order_no = v3.biz_order_no
  LEFT JOIN m ON env.biz_order_no = m.biz_order_no
  LEFT JOIN cm ON env.biz_order_no = cm.biz_order_no
  LEFT JOIN ins ON env.biz_order_no = ins.biz_order_no
  LEFT JOIN iid ON env.biz_order_no = iid.biz_order_no
  LEFT JOIN clm ON env.biz_order_no = clm.biz_order_no
)
SELECT *,
       CASE
         WHEN order_risk_score >= 55 THEN '\''REJECT'\''
         WHEN order_risk_score >= 25 THEN '\''MANUAL_REVIEW'\''
         ELSE '\''APPROVE'\''
       END AS decision_advice
FROM scored' \
  vr_envelope vr_face_id2_verify vr_criminal_record_check vr_credit_card_score vr_enterprise_4factor vr_vehicle_5items vr_vin_plate_consistency vr_vehicle_3factor_verify vr_vehicle_mortgage_status vr_commercial_vehicle_check vr_vehicle_insurance_status vr_insured_id_consistency vr_vehicle_claim_history

ensure_derived_view "vr_channel_summary" "构建业务进件渠道维度表" \
"SELECT DISTINCT channel,
        CASE channel
          WHEN 'dealer_east' THEN '华东经销商渠道'
          WHEN 'fleet_direct' THEN '重卡车队直连'
          WHEN 'broker_jiangsu' THEN '江苏助贷中介'
          WHEN 'nev_leasing' THEN '新能源融租渠道'
          WHEN 'online_app' THEN '线上直客进件'
          ELSE channel
        END AS channel_name
FROM vr_order_risk_summary" \
  vr_order_risk_summary

echo "[5/9] Publishing clean 6-entity/7-edge/6-mapping schema directly onto 'main'..."
VR_SCHEMA_RAW=$(cat "$PACK_DIR/schema.json")
api_ok POST "/api/xblue/schema?subgraph=main" \
  "$(printf '%s' "$VR_SCHEMA_RAW" | jq -c '. + {"force": true, "change_summary": "publish vehicle_api_risk 16-API model as clean main graph"}')" >/dev/null
api_ok PUT /api/xblue/subgraphs/main/competency-suite "$(cat "$PACK_DIR/competency.json")" >/dev/null

echo "[6/9] Registering alert rules & executing REAL MAP_MATERIALIZE jobs in topological order on 'main'..."
EXISTING_RULES=$(api_ok GET "/api/axflow/rules?limit=200")
while IFS= read -r rule_json; do
  r_name=$(printf '%s' "$rule_json" | jq -r '.name')
  if ! printf '%s' "$EXISTING_RULES" | jq -e --arg nm "$r_name" '(if type=="array" then . else (.items // []) end) | map(select(.name == $nm)) | length > 0' >/dev/null 2>&1; then
    api_ok POST /api/axflow/rules "$rule_json" >/dev/null
  fi
done < <(jq -c '.rules[]' "$PACK_DIR/rules.json")

MAPPINGS_JSON=$(api_ok GET "/api/xblue/mappings?subgraph=main")

run_mapping_by_name() {
  local mname=$1 mid trig_resp job_id
  mid=$(printf '%s' "$MAPPINGS_JSON" | jq -r --arg nm "$mname" '(if type == "array" then . else (.items // []) end) | map(select(.name == $nm))[0].id // empty')
  if [[ -z "$mid" ]]; then
    echo "vehicle_api_risk.sh: mapping '${mname}' not found in main" >&2
    exit 1
  fi
  trig_resp=$(api_ok POST "/api/xblue/mappings/${mid}/run" '{"mode":"FULL"}')
  job_id=$(printf '%s' "$trig_resp" | jq -r '.job_id')

  for _ in $(seq 1 90); do
    local runs_resp run_rec st
    runs_resp=$(api_ok GET "/api/xblue/mappings/${mid}/runs?limit=5")
    run_rec=$(printf '%s' "$runs_resp" | jq -c --arg jid "$job_id" '(if type == "array" then . else (.items // []) end) | map(select(.job_id == $jid))[0] // empty')
    if [[ -n "$run_rec" ]]; then
      st=$(printf '%s' "$run_rec" | jq -r '.status')
      if [[ "$st" == "SUCCEEDED" ]]; then
        local nu lu pw rej
        nu=$(printf '%s' "$run_rec" | jq -r '.nodes_upserted')
        lu=$(printf '%s' "$run_rec" | jq -r '.links_upserted')
        pw=$(printf '%s' "$run_rec" | jq -r '.points_written')
        rej=$(printf '%s' "$run_rec" | jq -r '.rows_rejected')
        echo "  Mapping ${mname} SUCCEEDED: nodes=${nu}, links=${lu}, series_pts=${pw}, rejected=${rej}"
        return 0
      elif [[ "$st" == "FAILED" ]]; then
        echo "vehicle_api_risk.sh: mapping ${mname} FAILED: ${run_rec}" >&2
        exit 1
      fi
    fi
    sleep 1
  done
  echo "vehicle_api_risk.sh: timeout waiting for mapping ${mname}" >&2
  exit 1
}

for mname in vr_map_channel vr_map_person vr_map_enterprise vr_map_vehicle vr_map_battery vr_map_order; do
  run_mapping_by_name "$mname"
done

echo "[7/9] Recomputing Graph Aggregates, Running Algorithms & L4 Certification on 'main'..."
api_ok POST /api/xblue/aggregate/recompute '{"subgraph_slug":"main"}' >/dev/null
sleep 4

api_ok POST /api/xblue/graph/algorithms/PAGERANK '{"subgraph":"main"}' >/dev/null
api_ok POST /api/xblue/graph/algorithms/LABEL_PROPAGATION '{"subgraph":"main"}' >/dev/null

CERT_OUT=$(api_ok POST /api/xblue/subgraphs/main/certify '{}')
CERT_LVL=$(printf '%s' "$CERT_OUT" | jq -r '.cert_level // empty')
echo "  main certification result: ${CERT_LVL} (score=$(printf '%s' "$CERT_OUT" | jq -r '.readiness_score // empty'))"
if [[ "$CERT_LVL" != "L4_CERTIFIED" ]]; then
  echo "vehicle_api_risk.sh: expected L4_CERTIFIED on main, got: ${CERT_OUT}" >&2
  exit 1
fi

echo "[8/9] Populating Metrics, Saved Queries, Glossary, Workflow, Simulation Sandbox, Agents & SOP Doc..."
refresh_ds_map
DS_ENV_ID=$(get_ds_id "vr_envelope")
DS_ORD_ID=$(get_ds_id "vr_order_risk_summary")
DS_TRK_ID=$(get_ds_id "vr_truck_trajectory_geo")
DS_BAT_ID=$(get_ds_id "vr_battery_series")

# Semantic Metrics
create_metric_if_missing() {
  local mname=$1 body=$2
  local existing
  existing=$(api_ok GET /api/analytics/metrics)
  if ! printf '%s' "$existing" | jq -e --arg nm "$mname" 'map(select(.name == $nm)) | length > 0' >/dev/null 2>&1; then
    api_ok POST /api/analytics/metrics "$body" >/dev/null
  fi
}

create_metric_if_missing "vr_api_total_calls" "$(jq -nc --arg dsid "$DS_ENV_ID" '{
  name: "vr_api_total_calls",
  display_name: "16类风控接口总调用量",
  description: "网关全量16类核验、三电及货车打点接口累计调用次数",
  dataset_id: $dsid,
  expression: "COUNT(*)",
  time_column: "call_time",
  default_grain: "DAY",
  dimensions: [
    {"name": "api_code", "column": "api_code", "display_name": "接口编码"},
    {"name": "channel", "column": "channel", "display_name": "进件渠道"}
  ],
  unit: "次",
  format: "0,0",
  synonyms: ["接口调用次数", "核验总请求数"],
  certified: true
}')"

create_metric_if_missing "vr_api_total_cost_yuan" "$(jq -nc --arg dsid "$DS_ENV_ID" '{
  name: "vr_api_total_cost_yuan",
  display_name: "三方接口累计费用",
  description: "外部征信、车辆核验、保险出险、电池及GPS接口累计账单金额",
  dataset_id: $dsid,
  expression: "SUM(CAST(cost_fen AS DOUBLE)) / 100.0",
  time_column: "call_time",
  default_grain: "DAY",
  dimensions: [
    {"name": "api_code", "column": "api_code", "display_name": "接口编码"},
    {"name": "channel", "column": "channel", "display_name": "进件渠道"}
  ],
  unit: "元",
  format: "0,0.00",
  synonyms: ["外部数据费用", "核验接口成本"],
  certified: true
}')"

create_metric_if_missing "vr_avg_order_risk" "$(jq -nc --arg dsid "$DS_ORD_ID" '{
  name: "vr_avg_order_risk",
  display_name: "车贷订单平均风险分",
  description: "单笔车贷/融租订单经16类接口交叉核验后的平均风险分",
  dataset_id: $dsid,
  expression: "AVG(order_risk_score)",
  time_column: "order_time",
  default_grain: "DAY",
  dimensions: [
    {"name": "channel", "column": "channel", "display_name": "进件渠道"},
    {"name": "decision_advice", "column": "decision_advice", "display_name": "拦截建议"}
  ],
  unit: "分",
  format: "0.0",
  synonyms: ["订单风险均值", "贷前平均风险分"],
  certified: true
}')"

create_metric_if_missing "vr_battery_avg_soh" "$(jq -nc --arg dsid "$DS_BAT_ID" '{
  name: "vr_battery_avg_soh",
  display_name: "动力电池平均健康度SOH",
  description: "新能源抵押/营运车辆电池包平均健康度百分比",
  dataset_id: $dsid,
  expression: "AVG(soh_pct)",
  time_column: "snap_time",
  default_grain: "MONTH",
  dimensions: [
    {"name": "health_grade", "column": "health_grade", "display_name": "健康评级"},
    {"name": "bms_fault_code", "column": "bms_fault_code", "display_name": "BMS故障码"}
  ],
  unit: "%",
  format: "0.00",
  synonyms: ["电池健康度", "SOH均值"],
  certified: true
}')"

create_metric_if_missing "vr_truck_breach_points" "$(jq -nc --arg dsid "$DS_TRK_ID" '{
  name: "vr_truck_breach_points",
  display_name: "货车累计越界打点数",
  description: "重卡脱离长三角合规运行走廊的GPS越界打点总数",
  dataset_id: $dsid,
  expression: "SUM(geofence_breach_pts)",
  default_grain: "DAY",
  dimensions: [
    {"name": "plate_no", "column": "plate_no", "display_name": "车牌号"}
  ],
  unit: "点",
  format: "0,0",
  synonyms: ["越界轨迹点", "偏离走廊打点数"],
  certified: true
}')"

# Saved Queries
EXISTING_SQ=$(api_ok GET /api/analytics/saved-queries)
create_sq_if_missing() {
  local qname=$1 sql=$2
  if ! printf '%s' "$EXISTING_SQ" | jq -e --arg nm "$qname" 'map(select(.name == $nm)) | length > 0' >/dev/null 2>&1; then
    api_ok POST /api/analytics/saved-queries "$(jq -nc --arg n "$qname" --arg s "$sql" '{
      name: $n,
      kind: "SQL",
      spec: { sql: $s },
      shared: true
    }')" >/dev/null
  fi
}

create_sq_if_missing "16类核验接口费用与耗时审计" \
  "SELECT api_code, api_name, COUNT(*) AS calls, ROUND(AVG(CAST(latency_ms AS DOUBLE)), 1) AS avg_ms, ROUND(SUM(CAST(cost_fen AS DOUBLE)) / 100.0, 2) AS total_yuan FROM vr_envelope GROUP BY 1, 2 ORDER BY total_yuan DESC"
create_sq_if_missing "同手机号团伙欺诈排查" \
  "SELECT id_card, person_name, mobile, credit_score, shared_phone_cnt, person_risk_score FROM vr_person_profile WHERE shared_phone_cnt >= 3 ORDER BY person_risk_score DESC"
create_sq_if_missing "一车多押与高频出险高危车辆排查" \
  "SELECT vin, plate_no, brand_model, mortgage_status, mortgage_count, claim_count_3y, total_payout_yuan, geofence_breach_pts, offline_alert_cnt FROM vr_vehicle_profile WHERE mortgage_count > 0 OR claim_count_3y >= 3 OR geofence_breach_pts > 0 OR offline_alert_cnt > 0 ORDER BY mortgage_count DESC, claim_count_3y DESC"
create_sq_if_missing "货车越界与GPS拆机离线明细" \
  "SELECT vin, plate_no, device_id, avg_speed_kmh, gps_point_cnt, geofence_breach_pts, offline_alert_cnt, last_lng, last_lat FROM vr_truck_trajectory_geo WHERE geofence_breach_pts > 0 OR offline_alert_cnt > 0 ORDER BY geofence_breach_pts DESC, offline_alert_cnt DESC"
create_sq_if_missing "新能源电池SOH低于75%热预警明细" \
  "SELECT battery_code, vin, snap_time, health_grade, bms_fault_code, soh_pct, cycle_count, max_temp_c, cell_diff_mv, thermal_alerts_90d FROM vr_battery_series WHERE soh_pct < 75.0 ORDER BY soh_pct ASC"

# Glossary Terms
for term_json in \
  '{"term":"SOH 电池健康度","definition":"State of Health，新能源动力电池当前满充容量与出厂额定容量的百分比；低于 75% 触发残值重估与热安全红线","synonyms":["电池健康度","电池残值健康度"]}' \
  '{"term":"一车多押","definition":"同一车架号（VIN）在多家金融机构或同一平台多笔工单中重复作为抵押标的的高危欺诈模式","synonyms":["重复抵押","多头借贷抵押车"]}' \
  '{"term":"工商四要素核验","definition":"对承运/担保企业的企业名称、统一社会信用代码（USCC）、法定代表人姓名及身份证号的一致性交叉核验","synonyms":["企业四要素","法人工商核验"]}' \
  '{"term":"货车越界与拆机离线","definition":"营运重卡 GPS 行驶轨迹脱离长三角合规走廊或终端突发离线（疑似屏蔽/拆机藏车）的贷后资产风险信号","synonyms":["轨迹越界","GPS拆机告警"]}'; do
  api_ok POST /api/axhub/glossary "$term_json" >/dev/null || true
done

# PROD Workflow
VR_FLOW_ID=$(api_ok GET "/api/axflow/flows?limit=100" | jq -r '(if type=="array" then . else (.items // []) end)[] | select(.slug == "vr-intercept-high-risk-order") | .id' | head -n 1 || true)
if [[ -z "$VR_FLOW_ID" || "$VR_FLOW_ID" == "null" ]]; then
  FLOW_BODY=$(jq -c 'del(.key)' "$PACK_DIR/flows/intercept_order.json")
  VR_FLOW_ID=$(api_ok POST /api/axflow/flows "$FLOW_BODY" | jq -r '.id')
  api_ok POST "/api/axflow/flows/$VR_FLOW_ID/versions" '{"note":"vehicle_api_risk intercept v1"}' >/dev/null
  api_ok POST "/api/axflow/flows/$VR_FLOW_ID/deploy" '{"version":1,"environment":"PROD"}' >/dev/null
fi

# Simulation Sandbox + 2 Real Stress Scenarios on `main`
SB_NAME="车贷三电衰减与货车越界违约压力推演沙盘"
VR_SB_ID=$(api_ok GET /api/axsim/sandboxes | jq -r --arg n "$SB_NAME" '(if type=="array" then . else (.items // []) end)[] | select(.name == $n) | .id' | head -n 1 || true)
if [[ -z "$VR_SB_ID" || "$VR_SB_ID" == "null" ]]; then
  VR_SB_ID=$(api_ok POST /api/axsim/sandboxes "$(jq -nc --arg n "$SB_NAME" '{
    name: $n,
    scope: {
      type_names: ["Person", "BatteryPack", "Vehicle", "Enterprise", "RiskOrder", "ChannelRiskCube"],
      link_types: ["APPLIED_BY", "INSTALLED_IN", "OWNED_BY_ENTERPRISE", "COLLATERAL_VEHICLE", "GUARANTEED_BY_ENT", "FROM_CHANNEL", "LEGAL_REP_OF"]
    }
  }')" | jq -r '.id')
fi

TOP_BAT_ID=$(api_ok GET "/api/xblue/nodes?subgraph=main&type_name=BatteryPack&limit=200" | jq -r '(if type=="array" then . else (.items // []) end) | sort_by(.metrics.soh_pct // 100)[0].id // empty')
TOP_ORD_ID=$(api_ok GET "/api/xblue/nodes?subgraph=main&type_name=RiskOrder&limit=200" | jq -r '(if type=="array" then . else (.items // []) end) | sort_by(-(.metrics.order_risk_score // 0))[0].id // empty')

if [[ -n "$TOP_BAT_ID" && -n "$TOP_ORD_ID" ]]; then
  api_ok POST "/api/axsim/sandboxes/${VR_SB_ID}/scenarios" "$(jq -nc --arg bid "$TOP_BAT_ID" '{
    name: "冬季极寒电池SOH骤降15%连带车辆与车队企业风险传导推演",
    actions: [{ target_node_id: $bid, metric_key: "soh_pct", mode: "ADD", value: -15.0 }],
    params: { mode: "STEPPED", horizon_steps: 6, damping: 0.85 }
  }')" >/dev/null
  api_ok POST "/api/axsim/sandboxes/${VR_SB_ID}/scenarios" "$(jq -nc --arg oid "$TOP_ORD_ID" '{
    name: "高危欺诈工单叠加一车多押跨主体与渠道敞口冲击推演",
    actions: [{ target_node_id: $oid, metric_key: "order_risk_score", mode: "ADD", value: 30.0 }],
    params: { mode: "STEPPED", horizon_steps: 6, damping: 0.85 }
  }')" >/dev/null
fi

# Domain Agents
EXISTING_AGENTS=$(api_ok GET "/api/axagent/agents?limit=100")
for af in "$PACK_DIR/agents/"*.json; do
  aname=$(jq -r '.name' "$af")
  if ! printf '%s' "$EXISTING_AGENTS" | jq -e --arg nm "$aname" '(if type=="array" then . else (.items // []) end) | map(select(.name == $nm)) | length > 0' >/dev/null 2>&1; then
    AID=$(api_ok POST /api/axagent/agents "$(cat "$af")" | jq -r '.id')
    api_ok POST "/api/axagent/agents/${AID}/publish" '{"note":"v1"}' >/dev/null || true
  fi
done

# Knowledge SOP Document
SOP_MD="# 车贷与营运货车 16 类接口贷前反欺诈与贷后监控规范

## 1. 贷前身份与企业四要素红线
- 人像/二要素比对相似度低于 0.85 或活体失败直接触发 REJECT。
- 同一手机号关联 >= 3 名不同身份证申请人，判定为疑似中介包装/团伙欺诈。
- 工商四要素核验不匹配或企业处于异常经营状态，禁止作为车队担保主体放款。

## 2. 抵押车辆与保险出险交叉核验
- 存在他行在押记录或同一 VIN 关联多笔在审订单（一车多押）立即阻断。
- 申明为非营运私家车但营运车核验返回网约车/道路货运性质，须转人工复核。
- 近 3 年出险 >= 4 次或存在水淹/火烧记录，下调抵押残值评估 25%。

## 3. 新能源三电健康与货车轨迹监控
- 动力电池健康度 SOH < 75% 且近 90 天存在热失控预警（BMS_THERMAL_WARN），触发高危告警。
- 营运重卡 GPS 轨迹脱离长三角合规走廊（经度 118.5~122.0，纬度 30.0~32.5）或终端突发 OFFLINE_ALERT 疑似拆机，须 2 小时内人工电核并派发资产保全工单。"

api_ok POST /api/documents/ingest "$(jq -nc --arg t "车贷与营运货车16类接口反欺诈核验规范" --arg c "$SOP_MD" '{
  title: $t,
  content: $c,
  source_name: "vehicle_risk_sop_v1.md"
}')" >/dev/null || true

echo "[9/9] Publishing 2 live Vehicle API Risk Dashboards..."
publish_dashboard_file() {
  local dfile=$1
  local def slug existing did pub_st
  def=$(cat "$dfile")
  slug=$(printf '%s' "$def" | jq -r '.slug')
  existing=$(api_try_get "/api/xblueview/dashboards/by-slug/${slug}")
  did=$(printf '%s' "$existing" | jq -r '.id // empty' 2>/dev/null || true)
  if [[ -n "$did" ]]; then
    api_ok DELETE "/api/xblueview/dashboards/${did}" >/dev/null
  fi
  did=$(api_ok POST /api/xblueview/dashboards "$(printf '%s' "$def" | jq -c '{name, slug, description, theme, zone_layout: "FREE_GRID", canvas: (.canvas | .zone_layout = "FREE_GRID")}')" | jq -r '.id')
  while IFS= read -r w_json; do
    api_ok POST "/api/xblueview/dashboards/${did}/widgets" "$w_json" >/dev/null
  done < <(printf '%s' "$def" | jq -c '.widgets[]')
  api_ok PUT "/api/xblueview/dashboards/${did}" "$(printf '%s' "$def" | jq -c '{canvas: .canvas}')" >/dev/null
  pub_st=$(api_ok POST "/api/xblueview/dashboards/${did}/publish" '{}' | jq -r '.status // empty')
  if [[ "$pub_st" != "PUBLISHED" ]]; then
    echo "vehicle_api_risk.sh: expected ${slug} PUBLISHED, got: ${pub_st}" >&2
    exit 1
  fi
  echo "  Dashboard ${slug} PUBLISHED (id=${did})"
}

publish_dashboard_file "$PACK_DIR/dashboards/cockpit.json"
publish_dashboard_file "$PACK_DIR/dashboards/gateway_audit.json"

echo "ALL 9 STAGES OF VEHICLE_API_RISK FULL-PLATFORM SHOWCASE COMPLETE!"
