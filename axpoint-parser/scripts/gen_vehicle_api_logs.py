#!/usr/bin/env python3
"""Generate realistic Chinese auto-finance / commercial-truck / NEV risk-control
API gateway JSONL logs covering all 16 verification & telemetry APIs.

Usage:
    python3 gen_vehicle_api_logs.py --out-dir /tmp/vehicle_logs
"""

from __future__ import annotations

import argparse
import json
import math
import random
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

SEED = 20261128

_ID_WEIGHTS = (7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2)
_ID_CHECK = "10X98765432"

_SURNAMES = [
    "张", "王", "李", "赵", "陈", "刘", "杨", "黄", "周", "吴",
    "徐", "孙", "胡", "朱", "高", "林", "何", "郭", "马", "罗",
]
_GIVEN = [
    "伟", "强", "敏", "静", "磊", "洋", "勇", "艳", "杰", "娟",
    "涛", "明", "超", "秀英", "霞", "平", "刚", "桂英", "浩", "宇",
    "鹏", "辉", "婷", "建华", "国强", "志明", "海燕", "晓峰", "文博", "思远",
]
_AREA_CODES = ["310101", "320505", "330106", "440304", "110105", "420102", "510107", "370202"]
_PROVINCE_PLATES = ["苏E", "沪A", "浙A", "粤B", "皖A", "鲁B", "鄂A", "川A"]
_TRUCK_BRANDS = [
    ("一汽解放", "J6P 6x4 牵引车", "DIESEL"),
    ("东风天龙", "KX 旗舰重卡", "DIESEL"),
    ("中国重汽", "豪沃TH7 4x2", "DIESEL"),
    ("福田欧曼", "EST-A 智蓝重卡", "NEV_HEAVY"),
    ("三一重卡", "江山平顶换电版", "NEV_HEAVY"),
]
_NEV_BRANDS = [
    ("比亚迪", "汉EV 创世版", "NEV_PASSENGER"),
    ("广汽埃安", "AION S Plus", "NEV_PASSENGER"),
    ("吉利几何", "几何A Pro", "NEV_PASSENGER"),
    ("远程新能源", "星享V6E 物流厢货", "NEV_VAN"),
    ("瑞驰新能源", "EC35II 城配微面", "NEV_VAN"),
]
_INSURERS = ["人保财险", "平安产险", "太保产险", "国寿财险", "大地保险"]
_BANKS = ["平安银行车贷部", "微众汽车金融", "上汽财务", "招商银行消费金融", "华东融资租赁公司"]
_CHANNELS = ["dealer_east", "fleet_direct", "broker_jiangsu", "nev_leasing", "online_app"]


def make_cn_id_card(idx: int) -> str:
    area = _AREA_CODES[idx % len(_AREA_CODES)]
    year = 1972 + (idx * 7) % 28
    month = 1 + (idx * 5) % 12
    day = 1 + (idx * 11) % 27
    seq = f"{100 + (idx * 13) % 899:03d}"
    body = f"{area}{year:04d}{month:02d}{day:02d}{seq}"
    chk = _ID_CHECK[sum(int(body[i]) * _ID_WEIGHTS[i] for i in range(17)) % 11]
    return body + chk


def make_cn_phone(idx: int) -> str:
    prefixes = ["138", "139", "150", "158", "186", "189", "177", "136"]
    return f"{prefixes[idx % len(prefixes)]}{10000000 + (idx * 7919) % 89999999:08d}"


def make_vin(idx: int, is_nev: bool) -> str:
    wmi = "LGX" if is_nev else "LSV"
    vds = f"{'NEV' if is_nev else 'TRK'}{idx % 10}A9"
    vis = f"N{idx % 9 + 1}{(100000 + idx * 3571) % 999999:06d}"
    return (wmi + vds + vis)[:17]


def make_uscc(idx: int) -> str:
    area = _AREA_CODES[idx % len(_AREA_CODES)]
    return f"91{area}MA1{idx:04d}X{idx % 9}K"


def ts_iso(dt: datetime) -> str:
    return dt.strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"


def generate_logs(out_dir: Path) -> dict[str, Any]:
    out_dir.mkdir(parents=True, exist_ok=True)
    rng = random.Random(SEED)
    base_time = datetime(2026, 11, 21, 0, 0, 0, tzinfo=UTC)

    persons: list[dict[str, Any]] = []
    for i in range(60):
        name = _SURNAMES[i % len(_SURNAMES)] + _GIVEN[(i * 3) % len(_GIVEN)]
        phone = make_cn_phone(48) if 48 <= i <= 52 else make_cn_phone(i)
        persons.append(
            {
                "person_idx": i,
                "name": name,
                "id_card": make_cn_id_card(i),
                "mobile": phone,
                "has_criminal": i in {5, 19, 37, 49},
                "face_fail": i in {8, 29, 50},
                "carrier_mismatch": i in {12, 29, 49, 51},
                "credit_score": (
                    rng.randint(460, 545)
                    if i in {5, 12, 19, 37, 48, 49, 50, 51, 52}
                    else rng.randint(635, 810)
                ),
            }
        )

    enterprises: list[dict[str, Any]] = []
    city_names = ["苏州", "上海", "杭州", "南京", "无锡", "宁波", "合肥", "常州"]
    ent_suffixes = ["供应链物流有限公司", "重卡运输车队有限公司", "新能源城配科技有限公司"]
    for i in range(15):
        legal_p = persons[i]
        city_prefix = city_names[i % len(city_names)]
        ent_suffix = ent_suffixes[i % len(ent_suffixes)]
        enterprises.append(
            {
                "ent_idx": i,
                "uscc": make_uscc(i),
                "company_name": f"{city_prefix}捷通{i + 1:02d}{ent_suffix}",
                "legal_name": legal_p["name"],
                "legal_id_card": legal_p["id_card"],
                "ent_4factor_mismatch": i in {4, 13},
            }
        )

    vehicles: list[dict[str, Any]] = []
    for i in range(80):
        is_truck = i < 35
        brand, model, vcat = (
            _TRUCK_BRANDS[i % len(_TRUCK_BRANDS)]
            if is_truck
            else _NEV_BRANDS[i % len(_NEV_BRANDS)]
        )
        is_nev = vcat.startswith("NEV")
        prov = _PROVINCE_PLATES[i % len(_PROVINCE_PLATES)]
        plate = (
            f"{prov}·D{10000 + i * 73:05d}"
            if is_nev
            else f"{prov}·{chr(65 + i % 24)}{2000 + i * 37:04d}"
        )
        vin = make_vin(i, is_nev)
        owner = persons[i % 60]
        ent = enterprises[13] if i in {62, 63, 64, 65, 66} else enterprises[i % 15]
        vehicles.append(
            {
                "veh_idx": i,
                "vin": vin,
                "plate_no": plate,
                "engine_no": f"ENG{2022 + i % 4}{(100000 + i * 4219) % 999999:06d}",
                "brand": brand,
                "model": model,
                "category": vcat,
                "is_truck": is_truck,
                "is_nev": is_nev,
                "battery_code": f"BAT-PACK-{2023 + i % 3}-{i + 1:04d}" if is_nev else None,
                "first_reg_date": f"{2021 + i % 5}-{1 + i % 12:02d}-{10 + i % 18:02d}",
                "owner": owner,
                "enterprise": ent,
                "mortgaged_other": i in {2, 11, 27, 44, 62, 63},
                "vin_plate_mismatch": i in {7, 33, 64},
                "veh_3factor_mismatch": i in {7, 33, 55},
                "claimed_non_commercial_but_commercial": i in {38, 41, 47, 58},
                "is_commercial": is_truck or (i in {38, 41, 47, 58, 70, 71}),
                "insured_mismatch": i in {9, 24, 65},
                "uninsured": i in {16, 44},
                "high_claim": i in {4, 18, 33, 47, 66},
                "battery_degraded": is_nev and (i in {20, 21, 40, 45, 62, 68}),
                "gps_geofence_breach": is_truck and (i in {3, 14, 27}),
                "gps_offline_tamper": is_truck and (i in {11, 22}),
            }
        )

    orders: list[dict[str, Any]] = []
    dup_veh_indices = [2, 11, 27, 44, 62, 63, 64, 65, 47, 18]
    for o_idx in range(90):
        veh = vehicles[o_idx] if o_idx < 80 else vehicles[dup_veh_indices[o_idx - 80]]
        applicant = persons[(o_idx * 7) % 60] if o_idx >= 80 else veh["owner"]
        order_time = base_time + timedelta(hours=o_idx * 1.6, minutes=rng.randint(0, 55))
        orders.append(
            {
                "order_no": f"ORD-202611-{o_idx + 1:05d}",
                "order_time": order_time,
                "channel": _CHANNELS[o_idx % len(_CHANNELS)],
                "loan_amount": round(
                    rng.uniform(180000, 480000) if veh["is_truck"] else rng.uniform(75000, 220000),
                    2,
                ),
                "declared_usage": "COMMERCIAL" if veh["is_truck"] else "NON_COMMERCIAL",
                "vehicle": veh,
                "applicant": applicant,
                "enterprise": veh["enterprise"],
            }
        )

    records: list[dict[str, Any]] = []
    samples_by_api: dict[str, dict[str, dict[str, Any]]] = {}
    trace_seq = 100000

    def emit(
        api_code: str,
        api_name: str,
        call_dt: datetime,
        channel: str,
        order_no: str | None,
        cost_fen: int,
        req_obj: dict[str, Any],
        resp_obj: dict[str, Any],
        *,
        is_anomaly: bool,
        stringify_body: bool = False,
    ) -> None:
        nonlocal trace_seq
        trace_seq += 1
        rec: dict[str, Any] = {
            "trace_id": f"GW-202611-{trace_seq}",
            "call_time": ts_iso(call_dt),
            "api_code": api_code,
            "api_name": api_name,
            "channel": channel,
            "biz_order_no": order_no,
            "http_status": 200,
            "biz_code": "0000",
            "latency_ms": rng.randint(45, 420),
            "cost_fen": cost_fen,
            "req_body": json.dumps(req_obj, ensure_ascii=False) if stringify_body else req_obj,
            "resp_body": json.dumps(resp_obj, ensure_ascii=False) if stringify_body else resp_obj,
        }
        records.append(rec)
        bucket = samples_by_api.setdefault(api_code, {})
        key = "anomaly" if is_anomaly else "normal"
        if key not in bucket:
            bucket[key] = rec

    for idx, od in enumerate(orders):
        t: datetime = od["order_time"]
        ch: str = od["channel"]
        ono: str = od["order_no"]
        p: dict[str, Any] = od["applicant"]
        v: dict[str, Any] = od["vehicle"]
        e: dict[str, Any] = od["enterprise"]
        as_str = idx % 4 == 3

        face_ok = not bool(p["face_fail"])
        emit(
            "FACE_ID2_VERIFY",
            "人像或二要素比对",
            t + timedelta(seconds=2),
            ch,
            ono,
            180,
            {"name": p["name"], "id_card": p["id_card"], "verify_mode": "FACE_AND_ID2"},
            {
                "matched": face_ok,
                "similarity_score": round(
                    rng.uniform(0.92, 0.99) if face_ok else rng.uniform(0.41, 0.67), 4
                ),
                "liveness_passed": face_ok,
                "reason": "CONSISTENT" if face_ok else "FACE_NOT_MATCH",
            },
            is_anomaly=not face_ok,
            stringify_body=as_str,
        )

        car_ok = not bool(p["carrier_mismatch"])
        emit(
            "CARRIER_3FACTOR",
            "运营商三要素核验",
            t + timedelta(seconds=5),
            ch,
            ono,
            120,
            {"name": p["name"], "id_card": p["id_card"], "mobile": p["mobile"]},
            {
                "matched": car_ok,
                "carrier": ["CMCC", "CUCC", "CTCC"][int(p["person_idx"]) % 3],
                "online_months": rng.randint(24, 96) if car_ok else rng.randint(1, 5),
                "phone_status": "NORMAL" if car_ok else "MISMATCH_OWNER",
            },
            is_anomaly=not car_ok,
            stringify_body=as_str,
        )

        emit(
            "CRIMINAL_RECORD_CHECK",
            "有无犯罪记录核查",
            t + timedelta(seconds=9),
            ch,
            ono,
            300,
            {"name": p["name"], "id_card": p["id_card"]},
            {
                "has_criminal_record": bool(p["has_criminal"]),
                "risk_level": "HIGH" if p["has_criminal"] else "NONE",
                "record_tags": ["FRAUD_OR_ECONOMIC"] if p["has_criminal"] else [],
            },
            is_anomaly=bool(p["has_criminal"]),
            stringify_body=as_str,
        )

        score = int(p["credit_score"])
        emit(
            "CREDIT_CARD_SCORE",
            "信用卡评分查询",
            t + timedelta(seconds=13),
            ch,
            ono,
            250,
            {"name": p["name"], "id_card": p["id_card"], "mobile": p["mobile"]},
            {
                "credit_score": score,
                "grade": "D" if score < 550 else ("B" if score < 680 else "A"),
                "overdue_90d_cnt_2y": rng.randint(2, 5) if score < 550 else 0,
                "credit_utilization_pct": round(
                    rng.uniform(82, 97) if score < 550 else rng.uniform(18, 55), 1
                ),
            },
            is_anomaly=score < 580,
            stringify_body=as_str,
        )

        ent_ok = not bool(e["ent_4factor_mismatch"])
        emit(
            "ENTERPRISE_4FACTOR",
            "工商四要素核验",
            t + timedelta(seconds=17),
            ch,
            ono,
            220,
            {
                "company_name": e["company_name"],
                "uscc": e["uscc"],
                "legal_name": e["legal_name"],
                "legal_id_card": e["legal_id_card"],
            },
            {
                "matched": ent_ok,
                "biz_status": "OPEN" if ent_ok else "ABNORMAL_OP",
                "mismatch_fields": [] if ent_ok else ["legal_id_card"],
                "reg_capital_wan": 500 if ent_ok else 50,
            },
            is_anomaly=not ent_ok,
            stringify_body=as_str,
        )

        emit(
            "VEHICLE_5ITEMS",
            "车五项查询",
            t + timedelta(seconds=21),
            ch,
            ono,
            150,
            {"vin": v["vin"], "plate_no": v["plate_no"]},
            {
                "vin": v["vin"],
                "plate_no": v["plate_no"],
                "engine_no": v["engine_no"],
                "brand_model": f"{v['brand']} {v['model']}",
                "first_reg_date": v["first_reg_date"],
                "vehicle_category": v["category"],
            },
            is_anomaly=False,
            stringify_body=as_str,
        )

        vp_ok = not bool(v["vin_plate_mismatch"])
        emit(
            "VIN_PLATE_CONSISTENCY",
            "车架号与车牌号一致性",
            t + timedelta(seconds=24),
            ch,
            ono,
            100,
            {"vin": v["vin"], "plate_no": v["plate_no"]},
            {
                "is_consistent": vp_ok,
                "registered_plate": (
                    v["plate_no"] if vp_ok else f"沪C·{9000 + int(v['veh_idx']):04d}"
                ),
            },
            is_anomaly=not vp_ok,
            stringify_body=as_str,
        )

        v3_ok = not bool(v["veh_3factor_mismatch"])
        emit(
            "VEHICLE_3FACTOR_VERIFY",
            "车辆一致性-三要素",
            t + timedelta(seconds=28),
            ch,
            ono,
            160,
            {"vin": v["vin"], "plate_no": v["plate_no"], "owner_name": p["name"]},
            {
                "is_consistent": v3_ok,
                "mismatch_reason": "NONE" if v3_ok else "OWNER_OR_PLATE_MISMATCH",
            },
            is_anomaly=not v3_ok,
            stringify_body=as_str,
        )

        mort = bool(v["mortgaged_other"])
        emit(
            "VEHICLE_MORTGAGE_STATUS",
            "车辆抵押情况查询",
            t + timedelta(seconds=32),
            ch,
            ono,
            260,
            {"vin": v["vin"], "plate_no": v["plate_no"]},
            {
                "is_mortgaged": mort,
                "mortgage_count": 2 if (mort and idx >= 80) else (1 if mort else 0),
                "mortgagee": _BANKS[int(v["veh_idx"]) % len(_BANKS)] if mort else None,
                "mortgage_status": "ACTIVE_PLEDGED" if mort else "UNENCUMBERED",
            },
            is_anomaly=mort,
            stringify_body=as_str,
        )

        is_comm = bool(v["is_commercial"])
        usage_conflict = (od["declared_usage"] == "NON_COMMERCIAL") and is_comm
        emit(
            "COMMERCIAL_VEHICLE_CHECK",
            "营运车核验",
            t + timedelta(seconds=36),
            ch,
            ono,
            140,
            {"vin": v["vin"], "plate_no": v["plate_no"], "declared_usage": od["declared_usage"]},
            {
                "is_commercial": is_comm,
                "use_nature": (
                    "ROAD_FREIGHT"
                    if v["is_truck"]
                    else ("ONLINE_RIDE_HAILING" if is_comm else "NON_OPERATING")
                ),
                "usage_conflict": usage_conflict,
            },
            is_anomaly=usage_conflict,
            stringify_body=as_str,
        )

        ins_ok = not bool(v["uninsured"])
        emit(
            "VEHICLE_INSURANCE_STATUS",
            "车辆投保情况查询",
            t + timedelta(seconds=40),
            ch,
            ono,
            180,
            {"vin": v["vin"], "plate_no": v["plate_no"]},
            {
                "is_insured": ins_ok,
                "insurer": _INSURERS[int(v["veh_idx"]) % len(_INSURERS)] if ins_ok else None,
                "policy_no": f"POL2026{int(v['veh_idx']):07d}" if ins_ok else None,
                "commercial_coverage_wan": 150.0 if ins_ok else 0.0,
                "expire_date": "2027-08-15" if ins_ok else "2026-06-01",
            },
            is_anomaly=not ins_ok,
            stringify_body=as_str,
        )

        ins_match = not bool(v["insured_mismatch"])
        emit(
            "INSURED_ID_CONSISTENCY",
            "被保险人证件号一致性",
            t + timedelta(seconds=44),
            ch,
            ono,
            120,
            {
                "vin": v["vin"],
                "policy_no": f"POL2026{int(v['veh_idx']):07d}",
                "id_card": p["id_card"],
            },
            {
                "is_consistent": ins_match,
                "relation_hint": "SELF" if ins_match else "UNRELATED_THIRD_PARTY",
            },
            is_anomaly=not ins_match,
            stringify_body=as_str,
        )

        claims = rng.randint(4, 7) if v["high_claim"] else rng.randint(0, 1)
        emit(
            "VEHICLE_CLAIM_HISTORY",
            "车辆出险次数查询",
            t + timedelta(seconds=48),
            ch,
            ono,
            240,
            {"vin": v["vin"], "plate_no": v["plate_no"], "years": 3},
            {
                "claim_count_3y": claims,
                "total_payout_yuan": round(claims * rng.uniform(8500, 26000), 2),
                "major_accident_flag": claims >= 4,
                "water_fire_flag": int(v["veh_idx"]) in {18, 47},
            },
            is_anomaly=claims >= 3,
            stringify_body=as_str,
        )

        if v["is_nev"]:
            for snap_i in range(3):
                snap_t = t - timedelta(days=(2 - snap_i) * 30)
                base_soh = (
                    74.0 - snap_i * 2.8 if v["battery_degraded"] else 96.5 - snap_i * 0.6
                )
                soh = round(base_soh + rng.uniform(-0.4, 0.4), 2)
                cycles = (
                    (980 + snap_i * 110) if v["battery_degraded"] else (180 + snap_i * 45)
                )
                cell_diff = (
                    rng.randint(58, 95) if v["battery_degraded"] else rng.randint(8, 24)
                )
                thermal = (snap_i + 1) if v["battery_degraded"] else 0

                emit(
                    "BATTERY_REALTIME_STATUS",
                    "电池情况查询",
                    snap_t + timedelta(seconds=52),
                    ch,
                    ono,
                    150,
                    {"vin": v["vin"], "battery_code": v["battery_code"]},
                    {
                        "soc_pct": round(rng.uniform(28, 92), 1),
                        "voltage_v": round(rng.uniform(355, 398), 1),
                        "max_temp_c": round(
                            rng.uniform(46, 56)
                            if v["battery_degraded"]
                            else rng.uniform(26, 36),
                            1,
                        ),
                        "cell_diff_mv": cell_diff,
                        "bms_fault_code": "BMS_THERMAL_WARN" if thermal > 0 else "OK",
                    },
                    is_anomaly=bool(v["battery_degraded"]),
                    stringify_body=as_str,
                )

                emit(
                    "BATTERY_HEALTH_ARCHIVE",
                    "电池健康档案查询",
                    snap_t + timedelta(seconds=56),
                    ch,
                    ono,
                    350,
                    {"vin": v["vin"], "battery_code": v["battery_code"]},
                    {
                        "soh_pct": soh,
                        "cycle_count": cycles,
                        "fast_charge_ratio_pct": round(
                            rng.uniform(72, 91)
                            if v["battery_degraded"]
                            else rng.uniform(20, 48),
                            1,
                        ),
                        "thermal_alerts_90d": thermal,
                        "health_grade": "D" if soh < 75 else ("C" if soh < 82 else "A"),
                        "estimated_residual_pct": round(
                            max(25.0, soh * 0.88 - thermal * 4.5), 1
                        ),
                    },
                    is_anomaly=soh < 80,
                    stringify_body=as_str,
                )

    for v in vehicles:
        if not v["is_truck"]:
            continue
        veh_idx = int(v["veh_idx"])
        start_lng = 120.2 + (veh_idx % 7) * 0.22
        start_lat = 30.8 + (veh_idx % 5) * 0.28
        n_pts = 80 if v["gps_offline_tamper"] else 200
        for step in range(n_pts):
            pt_time = base_time + timedelta(minutes=step * 15)
            if v["gps_geofence_breach"] and step >= 120:
                lng = round(
                    start_lng - (step - 110) * 0.055 + rng.uniform(-0.004, 0.004), 6
                )
                lat = round(
                    start_lat + (step - 110) * 0.042 + rng.uniform(-0.004, 0.004), 6
                )
                speed = round(rng.uniform(78, 96), 1)
                breach = True
            else:
                angle = step * 0.06 + veh_idx * 0.3
                lng = round(start_lng + math.cos(angle) * 0.35 + step * 0.002, 6)
                lat = round(start_lat + math.sin(angle) * 0.24 + step * 0.001, 6)
                speed = round(0.0 if (step % 18 in {0, 1}) else rng.uniform(42, 84), 1)
                breach = False
            emit(
                "TRUCK_GPS_TRACK_POINT",
                "货车行驶轨迹打点",
                pt_time,
                "iot_gps_gateway",
                None,
                2,
                {
                    "vin": v["vin"],
                    "plate_no": v["plate_no"],
                    "device_id": f"GPS-{veh_idx + 1:04d}",
                },
                {
                    "lng": lng,
                    "lat": lat,
                    "speed_kmh": speed,
                    "heading_deg": (step * 17) % 360,
                    "acc_on": speed > 0,
                    "mileage_km": round(
                        12000 + veh_idx * 850 + step * (speed * 0.25), 1
                    ),
                    "signal_status": (
                        "OFFLINE_ALERT"
                        if (v["gps_offline_tamper"] and step == n_pts - 1)
                        else "ONLINE"
                    ),
                },
                is_anomaly=breach or bool(v["gps_offline_tamper"] and step == n_pts - 1),
                stringify_body=False,
            )

    records.sort(key=lambda r: str(r["call_time"]))

    full_path = out_dir / "vehicle_gateway_api_logs.jsonl"
    with full_path.open("w", encoding="utf-8") as fh:
        for rec in records:
            fh.write(json.dumps(rec, ensure_ascii=False) + "\n")

    sample_path = out_dir / "sample_16_apis_32lines.jsonl"
    sample_lines: list[dict[str, Any]] = []
    for api_code in sorted(samples_by_api):
        bucket = samples_by_api[api_code]
        if "normal" in bucket:
            sample_lines.append(bucket["normal"])
        if "anomaly" in bucket:
            sample_lines.append(bucket["anomaly"])
    with sample_path.open("w", encoding="utf-8") as fh:
        for rec in sample_lines:
            fh.write(json.dumps(rec, ensure_ascii=False) + "\n")

    counts_by_api: dict[str, int] = {}
    for rec in records:
        c = str(rec["api_code"])
        counts_by_api[c] = counts_by_api.get(c, 0) + 1

    summary: dict[str, Any] = {
        "total_records": len(records),
        "api_type_count": len(counts_by_api),
        "counts_by_api": counts_by_api,
        "entities": {
            "persons": len(persons),
            "enterprises": len(enterprises),
            "vehicles": len(vehicles),
            "nev_vehicles": sum(1 for v in vehicles if v["is_nev"]),
            "trucks": sum(1 for v in vehicles if v["is_truck"]),
            "orders": len(orders),
        },
        "full_jsonl": str(full_path),
        "sample_jsonl": str(sample_path),
    }
    (out_dir / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    return summary


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate 16-API auto-finance / truck / NEV gateway JSONL logs."
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path("/tmp/vehicle_api_risk_logs"),
        help="Output directory for generated JSONL and summary files.",
    )
    args = parser.parse_args()
    summary = generate_logs(args.out_dir)
    print(json.dumps(summary, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
