from __future__ import annotations

import logging
import math
from collections.abc import Iterator, Mapping, Sequence
from typing import Any, Final, Literal
from urllib.parse import urljoin, urlparse

import httpx
import pyarrow as pa
import pyarrow.compute as pc

from connectors.base import ReadBatch
from packs.cn_equity_research.offline_seed import (
    DEFAULT_OFFLINE_SEED,
    FEED_ARROW_SCHEMAS,
    FEED_EQUITY_DAILY_BARS,
    FEED_MARKET_REGIME_DAILY,
    FEED_NAMES,
    FEED_PIT_FINANCIALS,
    FEED_SECTOR_CATALOG,
    FEED_SECURITY_UNIVERSE,
    FEED_SPECS,
    FEED_TRIPLE_BENCHMARKS_DAILY,
    build_discovered_objects,
    get_offline_feed_table,
)
from schemas import DiscoveredObject
from security import OutboundBlocked, SidecarError, check_outbound_url

logger = logging.getLogger(__name__)

ChannelKind = Literal["OFFLINE_SEED", "TOKEN", "PUBLIC"]

DEFAULT_TOKEN_API_BASE_URL: Final[str] = "https://api.tushare.pro"
DEFAULT_PUBLIC_API_BASE_URL: Final[str] = "https://quote.eastmoney.com/api/cn_equity"

_TOKEN_API_METHODS: Final[dict[str, str]] = {
    FEED_SECTOR_CATALOG: "sw_daily",
    FEED_SECURITY_UNIVERSE: "stock_basic",
    FEED_PIT_FINANCIALS: "fina_indicator_vip",
    FEED_EQUITY_DAILY_BARS: "daily",
    FEED_MARKET_REGIME_DAILY: "market_daily_info",
    FEED_TRIPLE_BENCHMARKS_DAILY: "index_daily",
}


def _extract_auth_token(credentials: Mapping[str, str]) -> str:
    """Extract bearer/API credential from sealed request memory without logging."""
    for key in ("api_token", "token", "api_key"):
        raw = credentials.get(key)
        if isinstance(raw, str) and raw.strip():
            return raw.strip()
    return ""


def _resolve_channel(
    params: Mapping[str, Any],
    credentials: Mapping[str, str],
) -> ChannelKind:
    """Resolve runtime data channel (OFFLINE_SEED, authenticated TOKEN, or PUBLIC)."""
    raw_mode = str(params.get("mode") or "").strip().upper()
    if raw_mode == "OFFLINE_SEED":
        return "OFFLINE_SEED"

    has_cred = bool(_extract_auth_token(credentials))
    if raw_mode == "TOKEN":
        if not has_cred:
            raise SidecarError(
                401,
                "TOKEN_INVALID",
                "API token credential is required when mode='TOKEN'",
            )
        return "TOKEN"
    if raw_mode == "PUBLIC":
        return "PUBLIC"
    if raw_mode in {"", "AUTO", "LIVE"}:
        return "TOKEN" if has_cred else "PUBLIC"

    raise SidecarError(
        400,
        "INVALID_ARGUMENT",
        f"unsupported cn_equity_research mode: {raw_mode!r}",
    )


def _parse_seed_param(params: Mapping[str, Any]) -> int:
    raw = params.get("seed", DEFAULT_OFFLINE_SEED)
    try:
        return int(raw)
    except (TypeError, ValueError) as exc:
        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"invalid integer seed parameter: {raw!r}",
        ) from exc


def _parse_timeout_s(params: Mapping[str, Any]) -> float:
    raw = params.get("timeout_s", 20.0)
    try:
        val = float(raw)
    except (TypeError, ValueError):
        val = 20.0
    return min(max(val, 1.0), 120.0)


def _coerce_cell(val: Any, target_type: pa.DataType, *, nullable: bool) -> Any:
    if val is None:
        if nullable:
            return None
        if pa.types.is_boolean(target_type):
            return False
        if pa.types.is_integer(target_type):
            return 0
        if pa.types.is_floating(target_type):
            return 0.0
        return ""

    if pa.types.is_boolean(target_type):
        if isinstance(val, bool):
            return val
        if isinstance(val, (int, float)):
            return bool(val != 0)
        return str(val).strip().lower() in {"1", "true", "yes", "y", "t"}

    if pa.types.is_integer(target_type):
        try:
            return int(val)
        except (TypeError, ValueError):
            return None if nullable else 0

    if pa.types.is_floating(target_type):
        try:
            f_val = float(val)
        except (TypeError, ValueError):
            return None if nullable else 0.0
        if not math.isfinite(f_val):
            return None if nullable else 0.0
        return f_val

    return str(val)


def records_to_typed_feed_table(
    feed_name: str,
    records: Sequence[Mapping[str, Any]],
) -> pa.Table:
    """Project and coerce upstream JSON records into exact canonical PyArrow schema."""
    schema = FEED_ARROW_SCHEMAS.get(feed_name)
    if schema is None:
        raise SidecarError(400, "INVALID_ARGUMENT", f"unknown feed: {feed_name!r}")

    arrays: list[pa.Array] = []
    for field in schema:
        col_vals = [
            _coerce_cell(rec.get(field.name), field.type, nullable=field.nullable)
            for rec in records
        ]
        arrays.append(pa.array(col_vals, type=field.type))
    return pa.Table.from_arrays(arrays, schema=schema)


def _extract_records_from_payload(payload: Any) -> list[dict[str, Any]]:
    """Extract row dicts from either columnar {fields, items} or row-oriented JSON."""
    if isinstance(payload, list):
        return [dict(item) for item in payload if isinstance(item, Mapping)]

    if not isinstance(payload, Mapping):
        raise SidecarError(
            502, "UPSTREAM_CONNECTOR", "upstream JSON response must be object or array"
        )

    # Tushare-style envelope: {"code": 0, "msg": "", "data": {"fields": [...], "items": [[...]]}}
    if "code" in payload and payload["code"] is not None:
        try:
            code_int = int(payload["code"])
        except (TypeError, ValueError):
            code_int = 0
        if code_int != 0:
            if code_int in {401, 403, -2001, 40001, 40101}:
                raise SidecarError(401, "TOKEN_INVALID", "upstream API rejected token credentials")
            raise SidecarError(
                502,
                "UPSTREAM_CONNECTOR",
                f"upstream market API returned error code {code_int}",
            )

    data_node = payload.get("data")
    if isinstance(data_node, Mapping):
        fields = data_node.get("fields")
        items = data_node.get("items")
        if isinstance(fields, list) and isinstance(items, list):
            col_names = [str(f) for f in fields]
            out_rows: list[dict[str, Any]] = []
            for row_vals in items:
                if isinstance(row_vals, (list, tuple)):
                    out_rows.append(dict(zip(col_names, row_vals, strict=False)))
                elif isinstance(row_vals, Mapping):
                    out_rows.append(dict(row_vals))
            return out_rows
        for nested_key in ("rows", "diff", "records", "list"):
            nested = data_node.get(nested_key)
            if isinstance(nested, list):
                return [dict(item) for item in nested if isinstance(item, Mapping)]
    elif isinstance(data_node, list):
        return [dict(item) for item in data_node if isinstance(item, Mapping)]

    for top_key in ("rows", "items", "records", "result"):
        top_list = payload.get(top_key)
        if isinstance(top_list, list):
            return [dict(item) for item in top_list if isinstance(item, Mapping)]

    return []


def _apply_cursor_filter(
    table: pa.Table,
    *,
    feed_name: str,
    sync_mode: str,
    cursor_column: str | None,
    cursor_from: str | None,
    inclusive: bool = False,
) -> tuple[pa.Table, str | None]:
    """Apply incremental cursor filter and compute observed max cursor_to."""
    eff_col: str | None = None
    if cursor_column is not None and cursor_column.strip():
        eff_col = cursor_column.strip()
        if eff_col not in table.schema.names:
            raise SidecarError(
                400,
                "INVALID_ARGUMENT",
                f"cursor_column {eff_col!r} not found in feed {feed_name!r}",
            )
    else:
        eff_col = FEED_SPECS[feed_name].suggested_cursor

    upper_sync = sync_mode.strip().upper()
    filtered = table
    if upper_sync in {"APPEND", "UPSERT"} and eff_col and cursor_from is not None:
        bound_str = cursor_from.strip()
        if bound_str:
            col_arr = filtered[eff_col]
            mask = (
                pc.greater_equal(col_arr, bound_str)
                if inclusive
                else pc.greater(col_arr, bound_str)
            )
            filtered = filtered.filter(mask)

    if eff_col and eff_col in filtered.schema.names:
        if filtered.num_rows > 0:
            sort_indices = pc.sort_indices(filtered, sort_keys=[(eff_col, "ascending")])
            filtered = filtered.take(sort_indices)
            max_scalar = pc.max(filtered[eff_col]).as_py()
            max_cursor = str(max_scalar) if max_scalar is not None else cursor_from
            return filtered, max_cursor
        return filtered, cursor_from

    return filtered, None


class CnEquityResearchProvider:
    """Controlled opt-in ExtensionFeedProvider for pack `cn_equity_research`."""

    def __init__(
        self,
        *,
        default_feed: str | None = None,
        transport: httpx.BaseTransport | None = None,
    ) -> None:
        if default_feed is not None and default_feed not in FEED_NAMES:
            raise ValueError(f"unknown default_feed: {default_feed!r}")
        self._default_feed = default_feed
        self._transport = transport

    def _resolve_feed_name(
        self,
        ref: Mapping[str, Any],
        params: Mapping[str, Any],
    ) -> str:
        for explicit_cand in (
            ref.get("feed"),
            ref.get("name"),
            ref.get("table"),
            ref.get("stream"),
            params.get("feed"),
        ):
            if isinstance(explicit_cand, str) and explicit_cand.strip():
                cleaned = explicit_cand.strip()
                if cleaned in FEED_NAMES:
                    return cleaned
                raise SidecarError(
                    400,
                    "INVALID_ARGUMENT",
                    f"unknown cn_equity_research feed {cleaned!r}; expected one of {FEED_NAMES}",
                )

        ref_pk = ref.get("provider_key")
        if isinstance(ref_pk, str) and ref_pk.strip() in FEED_NAMES:
            return ref_pk.strip()

        if self._default_feed is not None:
            return self._default_feed

        raise SidecarError(
            400,
            "INVALID_ARGUMENT",
            f"missing feed selector in ref/params; expected one of {FEED_NAMES}",
        )

    def _channel_base_url(self, channel: ChannelKind, params: Mapping[str, Any]) -> str:
        if channel == "TOKEN":
            url = str(params.get("token_api_base_url") or DEFAULT_TOKEN_API_BASE_URL).strip()
        else:
            url = str(params.get("public_api_base_url") or DEFAULT_PUBLIC_API_BASE_URL).strip()
        if not url:
            raise SidecarError(400, "INVALID_ARGUMENT", "upstream API base URL must not be empty")
        return url

    def _send_ssrf_safe_http(
        self,
        method: str,
        url: str,
        *,
        query_params: Mapping[str, str] | None = None,
        json_body: Mapping[str, Any] | None = None,
        req_headers: Mapping[str, str] | None = None,
        timeout_s: float = 20.0,
        allow_private_network: bool = False,
    ) -> httpx.Response:
        """Execute outbound HTTP request checking SSRF policy on initial URL and redirects."""
        current_url = url
        current_method = method.upper()
        cur_params: dict[str, str] | None = dict(query_params) if query_params else None
        cur_headers: dict[str, str] = dict(req_headers) if req_headers else {}
        initial_origin = urlparse(url).netloc.lower()

        with httpx.Client(
            transport=self._transport,
            timeout=timeout_s,
            follow_redirects=False,
            trust_env=False,
        ) as client:
            for _hop in range(6):
                check_outbound_url(current_url, allow_private_network=allow_private_network)
                resp = client.request(
                    current_method,
                    current_url,
                    params=cur_params,
                    json=json_body if current_method == "POST" else None,
                    headers=cur_headers,
                )
                if resp.status_code in {301, 302, 303, 307, 308} and "location" in resp.headers:
                    next_url = urljoin(str(resp.request.url), resp.headers["location"])
                    check_outbound_url(next_url, allow_private_network=allow_private_network)
                    if urlparse(next_url).netloc.lower() != initial_origin:
                        cur_headers.pop("Authorization", None)
                        json_body = None
                    current_url = next_url
                    cur_params = None
                    if resp.status_code == 303:
                        current_method = "GET"
                    continue
                return resp

        raise SidecarError(502, "UPSTREAM_CONNECTOR", "exceeded maximum HTTP redirects (5)")

    def _fetch_live_feed_table(
        self,
        *,
        channel: ChannelKind,
        feed_name: str,
        params: Mapping[str, Any],
        credentials: Mapping[str, str],
        cursor_from: str | None,
        limit: int | None,
        allow_private_network: bool,
    ) -> pa.Table:
        base_url = self._channel_base_url(channel, params)
        timeout_s = _parse_timeout_s(params)
        fallback_offline = bool(params.get("fallback_offline", False))

        # Validate configured base URL immediately before building any request
        check_outbound_url(base_url, allow_private_network=allow_private_network)
        logger.debug("Fetching cn_equity_research feed=%s via channel=%s", feed_name, channel)

        try:
            if channel == "TOKEN":
                auth_tok = _extract_auth_token(credentials)
                api_method = _TOKEN_API_METHODS[feed_name]
                req_params: dict[str, Any] = {"feed": feed_name}
                if cursor_from:
                    req_params["cursor_from"] = cursor_from
                if limit is not None:
                    req_params["limit"] = int(limit)

                resp = self._send_ssrf_safe_http(
                    "POST",
                    base_url,
                    json_body={
                        "api_name": api_method,
                        "token": auth_tok,
                        "params": req_params,
                    },
                    req_headers={
                        "Authorization": f"Bearer {auth_tok}",
                        "Accept": "application/json",
                    },
                    timeout_s=timeout_s,
                    allow_private_network=allow_private_network,
                )
                if resp.status_code in {401, 403}:
                    raise SidecarError(
                        401,
                        "TOKEN_INVALID",
                        f"token channel authentication rejected (HTTP {resp.status_code})",
                    )
            else:
                target_url = f"{base_url.rstrip('/')}/{feed_name}"
                q_params: dict[str, str] = {"feed": feed_name}
                if cursor_from:
                    q_params["cursor_from"] = cursor_from
                if limit is not None:
                    q_params["limit"] = str(int(limit))

                resp = self._send_ssrf_safe_http(
                    "GET",
                    target_url,
                    query_params=q_params,
                    req_headers={"Accept": "application/json"},
                    timeout_s=timeout_s,
                    allow_private_network=allow_private_network,
                )

            if resp.status_code >= 400:
                raise SidecarError(
                    502,
                    "UPSTREAM_CONNECTOR",
                    f"upstream {channel} channel returned HTTP {resp.status_code} for {feed_name}",
                )

            try:
                payload = resp.json()
            except ValueError as exc:
                raise SidecarError(
                    502,
                    "UPSTREAM_CONNECTOR",
                    f"upstream {channel} channel returned non-JSON payload for {feed_name}",
                ) from exc

            records = _extract_records_from_payload(payload)
            return records_to_typed_feed_table(feed_name, records)

        except OutboundBlocked:
            # Never bypass SSRF blocks even if fallback_offline=True!
            raise
        except SidecarError as exc:
            if fallback_offline and exc.error_code == "UPSTREAM_CONNECTOR":
                seed = _parse_seed_param(params)
                logger.warning(
                    "Upstream %s unavailable for feed=%s; using explicit fallback_offline seed=%d",
                    channel,
                    feed_name,
                    seed,
                )
                return get_offline_feed_table(feed_name, seed=seed)
            raise
        except httpx.HTTPError as exc:
            if fallback_offline:
                seed = _parse_seed_param(params)
                logger.warning(
                    "Upstream %s transport error for feed=%s; using fallback_offline seed=%d",
                    channel,
                    feed_name,
                    seed,
                )
                return get_offline_feed_table(feed_name, seed=seed)
            raise SidecarError(
                502,
                "UPSTREAM_CONNECTOR",
                f"HTTP transport error on {channel} channel for {feed_name}: {type(exc).__name__}",
            ) from exc

    def _load_feed_table(
        self,
        *,
        feed_name: str,
        params: Mapping[str, Any],
        credentials: Mapping[str, str],
        cursor_from: str | None,
        limit: int | None,
        allow_private_network: bool,
    ) -> pa.Table:
        channel = _resolve_channel(params, credentials)
        if channel == "OFFLINE_SEED":
            seed = _parse_seed_param(params)
            return get_offline_feed_table(feed_name, seed=seed)

        return self._fetch_live_feed_table(
            channel=channel,
            feed_name=feed_name,
            params=params,
            credentials=credentials,
            cursor_from=cursor_from,
            limit=limit,
            allow_private_network=allow_private_network,
        )

    def test_connection(
        self,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> tuple[bool, str]:
        channel = _resolve_channel(params, credentials)
        if channel == "OFFLINE_SEED":
            seed = _parse_seed_param(params)
            tbl = get_offline_feed_table(FEED_MARKET_REGIME_DAILY, seed=seed)
            return (
                True,
                f"cn_equity_research offline seed ready (seed={seed}, steps={tbl.num_rows})",
            )

        probe_feed = self._default_feed or FEED_MARKET_REGIME_DAILY
        self._fetch_live_feed_table(
            channel=channel,
            feed_name=probe_feed,
            params=params,
            credentials=credentials,
            cursor_from=None,
            limit=1,
            allow_private_network=allow_private_network,
        )
        return True, f"cn_equity_research {channel.lower()} channel ready"

    def discover(
        self,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> list[DiscoveredObject]:
        channel = _resolve_channel(params, credentials)
        if channel != "OFFLINE_SEED":
            base_url = self._channel_base_url(channel, params)
            check_outbound_url(base_url, allow_private_network=allow_private_network)
        return build_discovered_objects()

    def preview(
        self,
        ref: dict[str, Any],
        limit: int,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> pa.Table:
        capped = min(max(int(limit), 1), 1000)
        feed_name = self._resolve_feed_name(ref, params)
        tbl = self._load_feed_table(
            feed_name=feed_name,
            params=params,
            credentials=credentials,
            cursor_from=None,
            limit=capped,
            allow_private_network=allow_private_network,
        )
        return tbl.slice(0, min(capped, tbl.num_rows))

    def fetch_batches(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        batch_rows: int = 50_000,
        allow_private_network: bool = False,
    ) -> Iterator[ReadBatch]:
        feed_name = self._resolve_feed_name(ref, params)
        raw_tbl = self._load_feed_table(
            feed_name=feed_name,
            params=params,
            credentials=credentials,
            cursor_from=cursor_from if mode.strip().upper() in {"APPEND", "UPSERT"} else None,
            limit=None,
            allow_private_network=allow_private_network,
        )
        filtered_tbl, max_cursor = _apply_cursor_filter(
            raw_tbl,
            feed_name=feed_name,
            sync_mode=mode,
            cursor_column=cursor_column,
            cursor_from=cursor_from,
            inclusive=bool(params.get("cursor_inclusive", False)),
        )

        chunk_size = max(int(batch_rows), 1)
        if filtered_tbl.num_rows == 0:
            empty_arrays = [pa.array([], type=f.type) for f in filtered_tbl.schema]
            empty_rb = pa.RecordBatch.from_arrays(empty_arrays, schema=filtered_tbl.schema)
            yield ReadBatch(batch=empty_rb, cursor_to=max_cursor)
            return

        for rb in filtered_tbl.to_batches(max_chunksize=chunk_size):
            yield ReadBatch(batch=rb, cursor_to=max_cursor)


__all__ = [
    "ChannelKind",
    "CnEquityResearchProvider",
    "DEFAULT_PUBLIC_API_BASE_URL",
    "DEFAULT_TOKEN_API_BASE_URL",
    "records_to_typed_feed_table",
]
