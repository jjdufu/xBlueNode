from __future__ import annotations

from collections.abc import Iterator, Mapping
from typing import Any

import pyarrow as pa

from connectors.base import BaseConnector, ReadBatch
from packs import resolve_pack_provider, validate_pack_id, validate_provider_key
from schemas import ConnectorSpecModel, DiscoveredObject
from security import SidecarError

EXTENSION_FEED_SPEC = ConnectorSpecModel(
    connector_type="EXTENSION_FEED",
    display_name="Controlled Extension Feed",
    category="EXTENSION",
    config_schema={
        "type": "object",
        "required": ["pack_id", "provider_key"],
        "properties": {
            "pack_id": {"type": "string", "pattern": "^[a-z][a-z0-9_]{1,62}$"},
            "provider_key": {"type": "string", "pattern": "^[a-z][a-z0-9_]{1,62}$"},
            "params": {"type": "object"},
        },
    },
    secret_fields=["api_token", "api_key", "secret"],
    supports_modes=["SNAPSHOT", "APPEND", "UPSERT"],
    supports_discover=True,
    image_tier="lite",
)


class ExtensionFeedConnector(BaseConnector):
    """Controlled extension pack feed connector enforcing X-AxPoint-Enabled-Pack match."""

    spec = EXTENSION_FEED_SPEC

    def __init__(
        self,
        config: dict[str, Any],
        secrets: dict[str, str],
        *,
        allow_private_network: bool = False,
        tenant_id: str = "default",
        enabled_pack: str | None = None,
    ) -> None:
        super().__init__(
            config,
            secrets,
            allow_private_network=allow_private_network,
            tenant_id=tenant_id,
        )
        raw_pack = config.get("pack_id")
        cfg_pack = raw_pack.strip() if isinstance(raw_pack, str) else ""
        hdr_pack = enabled_pack.strip() if isinstance(enabled_pack, str) else ""

        # Enforce hard tenant pack activation gate BEFORE touching any pack module or network.
        if not hdr_pack or not cfg_pack or hdr_pack != cfg_pack:
            raise SidecarError(
                status_code=403,
                error_code="PACK_DISABLED",
                message="Extension pack is disabled for this tenant",
            )

        self.pack_id = validate_pack_id(cfg_pack)
        raw_provider = config.get("provider_key")
        provider_str = (
            raw_provider.strip()
            if isinstance(raw_provider, str) and raw_provider.strip()
            else "default"
        )
        self.provider_key = validate_provider_key(provider_str)
        raw_params = config.get("params")
        self.params: dict[str, Any] = dict(raw_params) if isinstance(raw_params, Mapping) else {}

    def _effective_provider_key(self, ref: Mapping[str, Any] | None = None) -> str:
        if ref is not None:
            ref_key = ref.get("provider_key")
            if isinstance(ref_key, str) and ref_key.strip():
                return validate_provider_key(ref_key)
        return self.provider_key

    def test(self) -> tuple[bool, str]:
        provider = resolve_pack_provider(self.pack_id, self.provider_key)
        return provider.test_connection(
            dict(self.params),
            dict(self.secrets),
            allow_private_network=self.allow_private_network,
        )

    def discover(self) -> list[DiscoveredObject]:
        provider = resolve_pack_provider(self.pack_id, self.provider_key)
        return provider.discover(
            dict(self.params),
            dict(self.secrets),
            allow_private_network=self.allow_private_network,
        )

    def preview(self, ref: dict[str, Any], limit: int) -> pa.Table:
        key = self._effective_provider_key(ref)
        provider = resolve_pack_provider(self.pack_id, key)
        return provider.preview(
            dict(ref),
            limit,
            dict(self.params),
            dict(self.secrets),
            allow_private_network=self.allow_private_network,
        )

    def read(
        self,
        ref: dict[str, Any],
        mode: str,
        cursor_column: str | None,
        cursor_from: str | None,
        batch_rows: int = 50_000,
        stream_offsets: dict[str, str] | None = None,
    ) -> Iterator[ReadBatch]:
        _ = stream_offsets
        key = self._effective_provider_key(ref)
        provider = resolve_pack_provider(self.pack_id, key)
        yield from provider.fetch_batches(
            dict(ref),
            mode,
            cursor_column,
            cursor_from,
            dict(self.params),
            dict(self.secrets),
            batch_rows=batch_rows,
            allow_private_network=self.allow_private_network,
        )
