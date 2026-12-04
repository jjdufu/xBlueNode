from __future__ import annotations

import importlib
import importlib.util
import re
from collections.abc import Iterator
from typing import Any, Protocol, overload, runtime_checkable

import pyarrow as pa

from connectors.base import ReadBatch
from schemas import DiscoveredObject
from security import SidecarError

PACK_ID_RE = re.compile(r"^[a-z][a-z0-9_]{1,62}$")
PROVIDER_KEY_RE = re.compile(r"^[a-z][a-z0-9_]{1,62}$")


@runtime_checkable
class ExtensionFeedProvider(Protocol):
    """Protocol implemented by opt-in extension pack data providers."""

    def test_connection(
        self,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> tuple[bool, str]:
        """Verify upstream endpoint reachability and optional credentials."""
        ...

    def discover(
        self,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> list[DiscoveredObject]:
        """Return discoverable logical feeds exposed by this extension provider."""
        ...

    def preview(
        self,
        ref: dict[str, Any],
        limit: int,
        params: dict[str, Any],
        credentials: dict[str, str],
        *,
        allow_private_network: bool = False,
    ) -> pa.Table:
        """Fetch up to `limit` sample rows as a PyArrow Table."""
        ...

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
        """Yield incremental or snapshot Arrow RecordBatches."""
        ...


_PACK_PROVIDERS: dict[tuple[str, str], ExtensionFeedProvider] = {}


def validate_pack_id(pack_id: str) -> str:
    """Validate extension pack identifier against ^[a-z][a-z0-9_]{1,62}$."""
    cleaned = pack_id.strip()
    if not PACK_ID_RE.fullmatch(cleaned):
        raise SidecarError(
            status_code=400,
            error_code="INVALID_ARGUMENT",
            message=f"invalid pack_id: {pack_id!r}",
        )
    return cleaned


def validate_provider_key(provider_key: str) -> str:
    """Validate extension provider key against ^[a-z][a-z0-9_]{1,62}$."""
    cleaned = provider_key.strip()
    if not PROVIDER_KEY_RE.fullmatch(cleaned):
        raise SidecarError(
            status_code=400,
            error_code="INVALID_ARGUMENT",
            message=f"invalid provider_key: {provider_key!r}",
        )
    return cleaned


@overload
def register_pack_provider(
    pack_id: str,
    provider_or_key: ExtensionFeedProvider,
) -> None: ...


@overload
def register_pack_provider(
    pack_id: str,
    provider_or_key: str,
    provider: ExtensionFeedProvider,
) -> None: ...


def register_pack_provider(
    pack_id: str,
    provider_or_key: str | ExtensionFeedProvider,
    provider: ExtensionFeedProvider | None = None,
) -> None:
    """Register an ExtensionFeedProvider for `(pack_id, provider_key)` or wildcard `*`."""
    valid_pack = validate_pack_id(pack_id)
    if isinstance(provider_or_key, str):
        if provider is None:
            raise SidecarError(
                400, "INVALID_ARGUMENT", "provider instance required when provider_key is given"
            )
        key = "*" if provider_or_key.strip() == "*" else validate_provider_key(provider_or_key)
        _PACK_PROVIDERS[(valid_pack, key)] = provider
    else:
        _PACK_PROVIDERS[(valid_pack, "*")] = provider_or_key


def unregister_pack_providers(pack_id: str) -> None:
    """Remove all registered providers for `pack_id` (used in isolated tests)."""
    valid_pack = validate_pack_id(pack_id)
    stale = [k for k in _PACK_PROVIDERS if k[0] == valid_pack]
    for k in stale:
        _PACK_PROVIDERS.pop(k, None)


def resolve_pack_provider(pack_id: str, provider_key: str = "default") -> ExtensionFeedProvider:
    """Resolve an ExtensionFeedProvider, lazily importing `packs.<pack_id>` if installed."""
    valid_pack = validate_pack_id(pack_id)
    valid_key = validate_provider_key(provider_key)

    found = _PACK_PROVIDERS.get((valid_pack, valid_key)) or _PACK_PROVIDERS.get((valid_pack, "*"))
    if found is not None:
        return found

    module_name = f"packs.{valid_pack}"
    if importlib.util.find_spec(module_name) is not None:
        importlib.import_module(module_name)
        found = _PACK_PROVIDERS.get((valid_pack, valid_key)) or _PACK_PROVIDERS.get(
            (valid_pack, "*")
        )
        if found is not None:
            return found

    raise SidecarError(
        status_code=404,
        error_code="PACK_PROVIDER_NOT_FOUND",
        message=f"provider {valid_key!r} is not registered in extension pack {valid_pack!r}",
    )
