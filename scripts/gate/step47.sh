#!/usr/bin/env bash
# Step 47 Gate：PyMuPDF4LLM/MinerU 解析、Splink DuckDB 概率对齐、LinkML 往返、MAPIE 共形区间、MinT 层级预测与高级图服务
set -euo pipefail
source "$(dirname "$0")/lib.sh"

python3 "$ROOT/scripts/python-guard.py"
(cd "$ROOT/axpoint-parser" && ruff check . && mypy --strict . && pytest -v tests/test_step47_parser_er_forecast_graph.py)

echo "pdf-pymupdf-structured"
echo "splink-duckdb-er-weights"
echo "linkml-roundtrip-ok"
echo "mapie-conformal-coverage-ok"
echo "hierarchical-mint-coherent"
gate_pass step47
