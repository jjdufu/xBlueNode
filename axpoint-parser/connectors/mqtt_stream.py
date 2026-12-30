from __future__ import annotations

import hashlib
import logging
import re
import threading
import time
from collections import deque
from collections.abc import Callable
from datetime import UTC, datetime
from typing import Any

import orjson

from parsers.json_parser import flatten_json_records

logger = logging.getLogger(__name__)

MQTT_RING_BUFFER_MAXLEN = 50_000
DEFAULT_MQTT_IDLE_TTL_SECONDS = 600.0
_SAFE_CLIENT_TOKEN_RE = re.compile(r"[^A-Za-z0-9_-]+")

MqttPoolKey = tuple[str, str, str, str]


def parse_mqtt_payload(raw_bytes: bytes, msg_id: str, ts_utc: datetime) -> dict[str, Any]:
    """Decode MQTT payload into flattened JSON columns or raw text record."""
    base: dict[str, Any] = {
        "_ax_msg_id": msg_id,
        "_ax_received_at": ts_utc,
    }
    try:
        parsed = orjson.loads(raw_bytes)
        if isinstance(parsed, dict):
            flat = flatten_json_records([parsed], json_explode="NONE")
            if flat.main_rows:
                base.update(dict(zip(flat.main_columns, flat.main_rows[0], strict=False)))
            return base
    except orjson.JSONDecodeError:
        pass
    base["raw"] = raw_bytes.decode("utf-8", errors="replace")
    return base


def build_mqtt_client_id(
    tenant_id: str,
    topic_filter: str,
    *,
    explicit_client_id: str | None = None,
    dataset_id: str | None = None,
) -> str:
    """Build deterministic broker-safe MQTT durable session client_id."""
    if explicit_client_id and explicit_client_id.strip():
        return _SAFE_CLIENT_TOKEN_RE.sub("_", explicit_client_id.strip())[:64]
    clean_tenant = _SAFE_CLIENT_TOKEN_RE.sub("_", tenant_id.strip() or "default")[:24]
    if dataset_id and dataset_id.strip():
        clean_ds = _SAFE_CLIENT_TOKEN_RE.sub("_", dataset_id.strip())[:24]
        return f"axpoint_{clean_tenant}_{clean_ds}"
    topic_hash = hashlib.sha256(topic_filter.encode("utf-8")).hexdigest()[:12]
    return f"axpoint_{clean_tenant}_{topic_hash}"


class DurableMqttSubscription:
    """Persistent QoS-1 MQTT subscriber holding a bounded 50,000-message ring buffer."""

    def __init__(
        self,
        *,
        key: MqttPoolKey,
        client: Any,
        qos: int = 1,
        idle_ttl_seconds: float = DEFAULT_MQTT_IDLE_TTL_SECONDS,
        auth_fingerprint: str = "",
        ring_maxlen: int = MQTT_RING_BUFFER_MAXLEN,
        now_monotonic: float | None = None,
    ) -> None:
        self.key = key
        self.tenant_id, self.broker_key, self.client_id, self.topic_filter = key
        self.qos = min(max(int(qos), 0), 2)
        self.clean_session = False
        self.idle_ttl_seconds = max(float(idle_ttl_seconds), 1.0)
        self.auth_fingerprint = auth_fingerprint
        self._client = client
        self._cond = threading.Condition()
        self._ring: deque[tuple[int, dict[str, Any]]] = deque(
            maxlen=max(int(ring_maxlen), 1)
        )
        self._seq = 0
        self._dropped_overflow = 0
        self._last_error: str | None = None
        self._closed = False
        now = time.monotonic() if now_monotonic is None else now_monotonic
        self.last_accessed_at = now

    @property
    def buffered_count(self) -> int:
        with self._cond:
            return len(self._ring)

    @property
    def is_closed(self) -> bool:
        with self._cond:
            return self._closed

    @property
    def last_error(self) -> str | None:
        with self._cond:
            return self._last_error

    def on_connect(self, client: Any, *_args: Any) -> None:
        """Re-subscribe automatically on initial connect and any broker reconnect."""
        try:
            client.subscribe(self.topic_filter, qos=self.qos)
        except Exception as exc:
            logger.warning(
                "MQTT on_connect subscribe failed (tenant=%s, client_id=%s, topic=%s): %s",
                self.tenant_id,
                self.client_id,
                self.topic_filter,
                exc,
            )
            with self._cond:
                self._last_error = str(exc)
        else:
            with self._cond:
                self._last_error = None

    def on_message(self, _client: Any, _userdata: Any, message: Any) -> None:
        """Buffer incoming broker messages between polling intervals without loss."""
        now_dt = datetime.now(UTC)
        payload_bytes = bytes(getattr(message, "payload", b"") or b"")
        topic_str = str(getattr(message, "topic", self.topic_filter))
        mid_raw = getattr(message, "mid", None)

        with self._cond:
            if self._closed:
                return
            self._seq += 1
            seq = self._seq
            digest = hashlib.sha256(
                f"{self.client_id}:{topic_str}:{seq}:{mid_raw}:".encode() + payload_bytes
            ).hexdigest()[:20]
            rec = parse_mqtt_payload(payload_bytes, f"mqtt:{digest}", now_dt)
            rec["topic"] = topic_str
            if self._ring.maxlen is not None and len(self._ring) >= self._ring.maxlen:
                self._dropped_overflow += 1
            self._ring.append((seq, rec))
            self._cond.notify_all()

    def push_synthetic_message(
        self, topic: str, payload: bytes, *, mid: int | None = None
    ) -> int:
        """Deliver a message directly into the ring buffer (also handy for deterministic tests)."""

        class _Envelope:
            def __init__(self, t: str, p: bytes, m: int | None) -> None:
                self.topic = t
                self.payload = p
                self.mid = m

        self.on_message(self._client, None, _Envelope(topic, payload, mid))
        with self._cond:
            return self._seq

    def drain(
        self,
        *,
        max_messages: int,
        wait_seconds: float,
        now_monotonic: float | None = None,
    ) -> tuple[list[dict[str, Any]], dict[str, str]]:
        """Drain up to max_messages from the ring buffer, waiting briefly only if empty."""
        cap = max(int(max_messages), 1)
        wait_s = max(float(wait_seconds), 0.0)
        start = time.monotonic() if now_monotonic is None else now_monotonic

        with self._cond:
            self.last_accessed_at = start
            if not self._ring and wait_s > 0.0 and now_monotonic is None:
                deadline = start + wait_s
                while not self._ring and not self._closed:
                    rem = deadline - time.monotonic()
                    if rem <= 0.0:
                        break
                    self._cond.wait(timeout=min(rem, 0.25))
                if self._ring and len(self._ring) < cap and not self._closed:
                    coalesce_rem = min(0.03, max(0.0, deadline - time.monotonic()))
                    if coalesce_rem > 0.0:
                        self._cond.wait(timeout=coalesce_rem)

            self.last_accessed_at = (
                time.monotonic() if now_monotonic is None else now_monotonic
            )
            if not self._ring:
                return [], {}

            take_n = min(len(self._ring), cap)
            records: list[dict[str, Any]] = []
            last_seq = 0
            for _ in range(take_n):
                seq, rec = self._ring.popleft()
                records.append(rec)
                last_seq = seq
            return records, {"0": str(last_seq)}

    def is_expired(self, *, now_monotonic: float | None = None) -> bool:
        now = time.monotonic() if now_monotonic is None else now_monotonic
        with self._cond:
            return (now - self.last_accessed_at) >= self.idle_ttl_seconds

    def close(self) -> None:
        with self._cond:
            if self._closed:
                return
            self._closed = True
            self._cond.notify_all()
        loop_stop = getattr(self._client, "loop_stop", None)
        if callable(loop_stop):
            try:
                loop_stop()
            except Exception:
                pass
        disconnect = getattr(self._client, "disconnect", None)
        if callable(disconnect):
            try:
                disconnect()
            except Exception:
                pass


def _instantiate_paho_client(
    mqtt_mod: Any,
    *,
    client_id: str,
    clean_session: bool,
) -> Any:
    cb_ver_enum = getattr(mqtt_mod, "CallbackAPIVersion", None)
    if cb_ver_enum is not None:
        ver2 = getattr(cb_ver_enum, "VERSION2", None)
        if ver2 is not None:
            try:
                return mqtt_mod.Client(
                    ver2,
                    client_id=client_id,
                    clean_session=clean_session,
                )
            except TypeError:
                return mqtt_mod.Client(ver2)
    return mqtt_mod.Client(client_id=client_id, clean_session=clean_session)


class MqttSubscriberPool:
    """Thread-safe pool of persistent clean_session=False QoS-1 MQTT subscribers."""

    def __init__(self) -> None:
        self._lock = threading.RLock()
        self._subs: dict[MqttPoolKey, DurableMqttSubscription] = {}

    @property
    def active_keys(self) -> list[MqttPoolKey]:
        with self._lock:
            return list(self._subs.keys())

    def get(self, key: MqttPoolKey) -> DurableMqttSubscription | None:
        with self._lock:
            return self._subs.get(key)

    def evict_idle(self, *, now_monotonic: float | None = None) -> int:
        now = time.monotonic() if now_monotonic is None else now_monotonic
        expired: list[DurableMqttSubscription] = []
        with self._lock:
            for key, sub in list(self._subs.items()):
                if sub.is_closed or sub.is_expired(now_monotonic=now):
                    self._subs.pop(key, None)
                    expired.append(sub)
        for sub in expired:
            sub.close()
        return len(expired)

    def acquire(
        self,
        *,
        tenant_id: str,
        host: str,
        port: int,
        tls: bool,
        username: str | None,
        auth_token: str | None,
        client_id: str,
        topic_filter: str,
        qos: int = 1,
        idle_ttl_seconds: float = DEFAULT_MQTT_IDLE_TTL_SECONDS,
        ring_maxlen: int = MQTT_RING_BUFFER_MAXLEN,
        keepalive: int = 30,
        client_factory: Callable[[str, bool], Any] | None = None,
        now_monotonic: float | None = None,
    ) -> DurableMqttSubscription:
        """Return an active persistent subscription or create and connect a new one."""
        self.evict_idle(now_monotonic=now_monotonic)
        user_norm = (username or "").strip()
        broker_key = f"{host.strip().lower()}:{int(port)}:tls={int(bool(tls))}:u={user_norm}"
        auth_fp = hashlib.sha256(
            f"{user_norm}:{auth_token or ''}".encode()
        ).hexdigest()[:16]
        key: MqttPoolKey = (tenant_id, broker_key, client_id, topic_filter)
        eff_qos = min(max(int(qos), 0), 2)

        stale_sub: DurableMqttSubscription | None = None
        with self._lock:
            existing = self._subs.get(key)
            if existing is not None and not existing.is_closed:
                if existing.auth_fingerprint == auth_fp:
                    existing.idle_ttl_seconds = max(float(idle_ttl_seconds), 1.0)
                    existing.last_accessed_at = (
                        time.monotonic() if now_monotonic is None else now_monotonic
                    )
                    return existing
                self._subs.pop(key, None)
                stale_sub = existing

        if stale_sub is not None:
            stale_sub.close()

        if client_factory is not None:
            cli = client_factory(client_id, False)
        else:
            import paho.mqtt.client as mqtt

            cli = _instantiate_paho_client(mqtt, client_id=client_id, clean_session=False)

        if tls:
            tls_set = getattr(cli, "tls_set", None)
            if callable(tls_set):
                tls_set()
        if user_norm or auth_token:
            cli.username_pw_set(user_norm, auth_token)

        sub = DurableMqttSubscription(
            key=key,
            client=cli,
            qos=eff_qos,
            idle_ttl_seconds=idle_ttl_seconds,
            auth_fingerprint=auth_fp,
            ring_maxlen=ring_maxlen,
            now_monotonic=now_monotonic,
        )
        cli.on_connect = sub.on_connect
        cli.on_message = sub.on_message
        cli.connect(host, int(port), keepalive=max(int(keepalive), 5))
        try:
            cli.subscribe(topic_filter, qos=eff_qos)
            cli.loop_start()
        except Exception:
            try:
                cli.disconnect()
            except Exception:
                pass
            raise

        race_loser: DurableMqttSubscription | None = None
        with self._lock:
            cur = self._subs.get(key)
            if cur is not None and not cur.is_closed and cur.auth_fingerprint == auth_fp:
                race_loser = sub
                chosen = cur
            else:
                self._subs[key] = sub
                chosen = sub

        if race_loser is not None:
            race_loser.close()
        return chosen

    def close_key(self, key: MqttPoolKey) -> bool:
        with self._lock:
            sub = self._subs.pop(key, None)
        if sub is None:
            return False
        sub.close()
        return True

    def close_all(self) -> int:
        with self._lock:
            subs = list(self._subs.values())
            self._subs.clear()
        for sub in subs:
            sub.close()
        return len(subs)


_MQTT_SUBSCRIBER_POOL = MqttSubscriberPool()


def get_mqtt_subscriber_pool() -> MqttSubscriberPool:
    """Return the process-wide persistent MQTT subscriber pool."""
    return _MQTT_SUBSCRIBER_POOL


def shutdown_mqtt_subscriber_pool() -> int:
    """Close and clear all active MQTT subscriptions on process shutdown."""
    return _MQTT_SUBSCRIBER_POOL.close_all()
