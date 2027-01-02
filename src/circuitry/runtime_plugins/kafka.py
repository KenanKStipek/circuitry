"""Kafka pub/sub runtime plugin.

Optional dep: ``confluent-kafka``. Its extra is ``kafka``.

Publishes JSON-encoded lifecycle events to the configured topic.

Its settings are in ``recorders.kinds``.
"""

from __future__ import annotations

import importlib.util
from collections.abc import Mapping
from typing import Any

from ._pubsub import PubSubBase


class KafkaPlugin(PubSubBase):
    name: str = "kafka"
    kind = "kafka"

    def __init__(self) -> None:
        super().__init__()
        self._producer: Any = None

    def _check_dep(self) -> tuple[bool, list[str]]:
        if importlib.util.find_spec("confluent_kafka") is None:
            return False, ["library:confluent-kafka"]
        return True, []

    def _open_publisher(self, settings: Mapping[str, Any]) -> None:
        from confluent_kafka import Producer  # type: ignore[import-not-found]

        if not settings["brokers"]:
            raise RuntimeError("kafka: it needs `brokers`, or the variable KAFKA_BROKERS.")
        producer_config: dict[str, Any] = {"bootstrap.servers": settings["brokers"]}
        if settings["client_id"]:
            producer_config["client.id"] = settings["client_id"]
        producer_config.update(settings["producer_config"] or {})
        self._producer = Producer(producer_config)

    def _publish(self, topic: str, payload: bytes) -> None:
        self._producer.produce(topic, value=payload)
        # poll(0) services delivery callbacks; not strictly required
        # for fire-and-forget but keeps the queue from filling.
        self._producer.poll(0)

    def _close_publisher(self) -> None:
        if self._producer is not None:
            try:
                # Ensure all queued messages are delivered before closing.
                self._producer.flush(timeout=5.0)
            except Exception:
                pass
            self._producer = None


def plugin() -> KafkaPlugin:
    return KafkaPlugin()
