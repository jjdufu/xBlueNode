from __future__ import annotations

from pathlib import Path

import orjson

from parsers.engine import parse_unified

FIXTURES_DIR = Path(__file__).resolve().parent / "fixtures"


def test_api_orders_json_explode_modes_and_schema_archive(tmp_path: Path) -> None:
    raw = (FIXTURES_DIR / "api_orders.json").read_bytes()

    # AUTO mode: main table + exploded child table with _parent_row
    res_auto = parse_unified("api_orders.json", raw, data_root=tmp_path)
    by_name = {t.table_name: t for t in res_auto.tables}
    assert "api_orders" in by_name
    assert "api_orders__lines" in by_name

    main_tbl = by_name["api_orders"]
    child_tbl = by_name["api_orders__lines"]
    assert main_tbl.row_count == 200
    assert "customer.name" in {c.name for c in main_tbl.columns}
    assert "_parent_row" in {c.name for c in child_tbl.columns}

    # Verify genson .schema.json archive was created alongside staging parquet
    schema_path = (
        tmp_path / "tenants" / "default" / "staging" / res_auto.parse_id / "api_orders.schema.json"
    )
    assert schema_path.is_file()
    schema_obj = orjson.loads(schema_path.read_bytes())
    assert schema_obj["type"] == "object"

    # NONE mode: single table with lines kept as JSON column
    res_none = parse_unified(
        "api_orders.json", raw, options={"json_explode": "NONE"}, data_root=tmp_path
    )
    assert len(res_none.tables) == 1
    col_map = {c.name: c.data_type for c in res_none.tables[0].columns}
    assert col_map["lines"] == "JSON"

    # ALL mode: Cartesian expansion into main table
    res_all = parse_unified(
        "api_orders.json", raw, options={"json_explode": "ALL"}, data_root=tmp_path
    )
    assert len(res_all.tables) == 1
    assert res_all.tables[0].row_count == child_tbl.row_count


def test_events_jsonl_5000_rows(tmp_path: Path) -> None:
    res = parse_unified(
        "events.jsonl", (FIXTURES_DIR / "events.jsonl").read_bytes(), data_root=tmp_path
    )
    assert res.source_format == "jsonl"
    assert len(res.tables) == 1
    assert res.tables[0].row_count == 5000


def test_heterogeneous_api_gateway_jsonl_split_and_nested_json_strings(tmp_path: Path) -> None:
    from parsers.engine import parse_preview

    lines = [
        {
            "trace_id": "T1",
            "call_time": "2026-11-28T09:00:00Z",
            "api_code": "VEHICLE_MORTGAGE",
            "latency_ms": 120,
            "req_body": '{"vin":"LSV12345678901234","plate_no":"苏E12345"}',
            "resp_body": '{"is_mortgaged":true,"mortgage_count":2}',
        },
        {
            "trace_id": "T2",
            "call_time": "2026-11-28T09:01:00Z",
            "api_code": "VEHICLE_MORTGAGE",
            "latency_ms": 95,
            "req_body": {"vin": "LSV12345678901235", "plate_no": "沪A88888"},
            "resp_body": {"is_mortgaged": False, "mortgage_count": 0},
        },
        {
            "trace_id": "T3",
            "call_time": "2026-11-28T09:02:00Z",
            "api_code": "CARRIER_3FACTOR",
            "latency_ms": 88,
            "req_body": '{"name":"张伟","id_card":"310101198506151011","mobile":"13812345678"}',
            "resp_body": '{"matched":true,"online_months":48}',
        },
        {
            "trace_id": "T4",
            "call_time": "2026-11-28T09:03:00Z",
            "api_code": "CARRIER_3FACTOR",
            "latency_ms": 102,
            "req_body": {"name": "李敏", "id_card": "32050519881120232X", "mobile": "13987654321"},
            "resp_body": {"matched": False, "online_months": 3},
        },
    ]
    raw = "\n".join(orjson.dumps(r).decode("utf-8") for r in lines).encode("utf-8")

    # Works even when uploaded with .log suffix + split_by=AUTO
    res = parse_unified(
        "gateway_calls.log",
        raw,
        options={"split_by": "AUTO", "parse_nested_json": "AUTO"},
        data_root=tmp_path,
    )
    by_name = {t.table_name: t for t in res.tables}
    assert "gateway_calls__envelope" in by_name
    assert "gateway_calls__vehicle_mortgage" in by_name
    assert "gateway_calls__carrier_3factor" in by_name
    assert by_name["gateway_calls__envelope"].row_count == 4

    mort_cols = {c.name: c.data_type for c in by_name["gateway_calls__vehicle_mortgage"].columns}
    assert mort_cols["req_body.vin"] == "STRING"
    assert mort_cols["resp_body.is_mortgaged"] == "BOOLEAN"
    assert mort_cols["resp_body.mortgage_count"] == "INT64"

    car_pii = {c.name: c.pii_category for c in by_name["gateway_calls__carrier_3factor"].columns}
    assert car_pii["req_body.mobile"] == "PHONE"

    # Dry-run preview does not write staging files
    prev = parse_preview("gateway_calls.jsonl", raw, options={"split_by": "api_code"})
    assert len(prev.tables) == 3
